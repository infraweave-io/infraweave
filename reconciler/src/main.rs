use std::collections::VecDeque;

use env_common::interface::{
    drift_check_lease_epoch, initialize_project_id_and_region, next_scheduled_drift_check_epoch,
    with_workload_account, GenericCloudHandler,
};
use env_common::logic::{driftcheck_infra, set_next_drift_check_epoch};
use env_common::telemetry;
use env_defs::{CloudHandlerError, CloudProvider, DeploymentResp};
use futures::stream::{self, StreamExt};
use lambda_runtime::{service_fn, Error, LambdaEvent};
use log::{error, info, warn};
use serde_json::{json, Value};
use tracing::Instrument;

const MAX_STARTS_ENV: &str = "INFRAWEAVE_RECONCILER_MAX_STARTS";
const DEFAULT_MAX_STARTS: usize = 50;
const CONCURRENCY_ENV: &str = "INFRAWEAVE_RECONCILER_CONCURRENCY";
const DEFAULT_CONCURRENCY: usize = 10;

#[derive(PartialEq)]
enum Outcome {
    Started,
    Skipped,
    Failed,
}

fn env_usize(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Err(_) => default,
        Ok(value) => match value.parse::<usize>() {
            Ok(n) if n > 0 => n,
            _ => {
                warn!("Invalid {}={:?}, using {}", name, value, default);
                default
            }
        },
    }
}

/// Up to `cap` items, one from each group in turn, oldest first within a group.
/// The group whose oldest item has waited longest goes first, so when the cap
/// is reached it is the most recently served groups that wait for the next run.
fn select_round_robin<T>(groups: Vec<Vec<T>>, cap: usize, due_at: impl Fn(&T) -> i128) -> Vec<T> {
    let mut groups: Vec<VecDeque<T>> = groups
        .into_iter()
        .filter(|group| !group.is_empty())
        .map(|mut group| {
            group.sort_by_key(&due_at);
            VecDeque::from(group)
        })
        .collect();
    groups.sort_by_key(|group| due_at(&group[0]));

    let mut selected = Vec::new();
    while selected.len() < cap && !groups.is_empty() {
        for group in groups.iter_mut() {
            if selected.len() == cap {
                break;
            }
            if let Some(item) = group.pop_front() {
                selected.push(item);
            }
        }
        groups.retain(|group| !group.is_empty());
    }
    selected
}

/// Starts one drift check, then records when the deployment is next due.
async fn drift_check(deployment: DeploymentResp, region: String) -> Outcome {
    // One span per deployment rather than one for the whole invocation.
    // Drift checks run concurrently, so without this their work interleaves
    // under a single span and a trace search by deployment cannot tell which
    // of them failed. These are the same correlation keys internal-api and
    // the runner use, so one deployment's history spans all three services.
    let span = tracing::info_span!(
        "driftcheck",
        infraweave.deployment_id = %deployment.deployment_id,
        infraweave.environment_id = %deployment.environment,
    );
    let project_id = deployment.project_id.clone();

    with_workload_account(project_id, async move {
        let remediate = deployment.drift_detection.auto_remediate;
        info!(
            "Starting scheduled drift check for {} in {} with auto_remediate={}",
            deployment.deployment_id, deployment.environment, remediate
        );
        let handler = GenericCloudHandler::workload(&deployment.project_id, &region).await;
        let result = driftcheck_infra(
            &handler,
            &deployment.deployment_id,
            &deployment.environment,
            remediate,
            deployment.extra_data.clone(),
            env_defs::Initiator::Reconciler("InfraWeave".to_string()),
        )
        .await;

        let (outcome, next_epoch) = match result {
            Ok(_) => {
                info!("Successfully requested drift check");
                // A plan writes only its own row until it finishes, so lease the
                // deployment here. An apply leases it in its own status updates.
                (Outcome::Started, (!remediate).then(drift_check_lease_epoch))
            }
            Err(e)
                if matches!(
                    e.downcast_ref::<CloudHandlerError>(),
                    Some(CloudHandlerError::JobAlreadyInProgress(_))
                ) =>
            {
                info!("Skipping drift check: {}", e);
                // Renew the lease, so a runner that died without a final status
                // is retried once per lease rather than on every run.
                (Outcome::Skipped, Some(drift_check_lease_epoch()))
            }
            Err(e) => {
                error!("Failed to request drift check: {}", e);
                // Try again one interval from now, as if the check had run,
                // rather than on every run of the reconciler.
                let retry = next_scheduled_drift_check_epoch(&deployment.drift_detection);
                (Outcome::Failed, Some(retry))
            }
        };

        if let Some(epoch) = next_epoch {
            if let Err(e) = set_next_drift_check_epoch(
                &handler,
                &deployment.deployment_id,
                &deployment.environment,
                epoch,
            )
            .await
            {
                error!("Failed to set the next drift check: {}", e);
            }
        }
        outcome
    })
    .instrument(span)
    .await
}

// The service-entry span is the one main wraps this in, which carries otel.kind
// and the adopted trace context; this is its child.
#[tracing::instrument(skip(event))]
async fn func(event: LambdaEvent<Value>) -> Result<Value, Error> {
    let (_event, _context) = event.into_parts();

    let max_starts = env_usize(MAX_STARTS_ENV, DEFAULT_MAX_STARTS);
    let concurrency = env_usize(CONCURRENCY_ENV, DEFAULT_CONCURRENCY);

    let handler = GenericCloudHandler::default().await;
    let region = handler.get_region().to_string();
    // Fail the run rather than report an empty success, so the error shows.
    let projects = handler.get_all_projects().await.map_err(|e| {
        error!("Failed to list projects: {}", e);
        format!("Failed to list projects: {}", e)
    })?;

    // Each project's due deployments in this region, read with that project's
    // workload credentials.
    let due: Vec<Vec<DeploymentResp>> = stream::iter(projects)
        .map(|project| {
            let region = region.clone();
            async move {
                let project_id = project.project_id;
                with_workload_account(project_id.clone(), async {
                    let handler = GenericCloudHandler::workload(&project_id, &region).await;
                    match handler.get_deployments_to_driftcheck().await {
                        Ok(deployments) => deployments,
                        Err(e) => {
                            error!(
                                "Failed to get deployments to check for drift in {}: {}",
                                project_id, e
                            );
                            vec![]
                        }
                    }
                })
                .await
            }
        })
        .buffer_unordered(concurrency)
        .collect()
        .await;
    let found: usize = due.iter().map(Vec::len).sum();

    // The rest stay due and are picked up on the next run.
    let selected = select_round_robin(due, max_starts, |d| d.next_drift_check_epoch);
    let drift_checked_deployment_ids = selected
        .iter()
        .map(|deployment| {
            json!({
                "project_id": deployment.project_id,
                "deployment_id": deployment.deployment_id,
                "environment": deployment.environment,
            })
        })
        .collect::<Vec<Value>>();

    let outcomes: Vec<Outcome> = stream::iter(selected)
        .map(|deployment| drift_check(deployment, region.clone()))
        .buffer_unordered(concurrency)
        .collect()
        .await;
    let count = |outcome: Outcome| outcomes.iter().filter(|o| **o == outcome).count();
    let (started, skipped, failed) = (
        count(Outcome::Started),
        count(Outcome::Skipped),
        count(Outcome::Failed),
    );
    info!(
        "Drift checks in {}: found {}, started {}, skipped {}, failed {}",
        region, found, started, skipped, failed
    );

    let response = json!({
        "status": "successful",
        "region": region,
        "found": found,
        "started": started,
        "skipped": skipped,
        "failed": failed,
        "drift_checked_deployments": drift_checked_deployment_ids,
    });
    println!("{}", serde_json::to_string_pretty(&response).unwrap());
    Ok(response)
}

#[tokio::main]
async fn main() -> Result<(), Error> {
    // Choose the crypto provider before anything sets up TLS, as every binary
    // does, rather than rely on rustls picking one from its enabled features.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    telemetry::init_tracing("reconciler")
        .await
        .expect("Failed to initialize tracing.");
    initialize_project_id_and_region().await;

    let fun = service_fn(|event| async move {
        // Service-entry span for this run, joined to whatever trace the runtime
        // propagated; entry_span resolves that per platform so nothing here is
        // tied to one cloud.
        let response = func(event).instrument(telemetry::entry_span()).await;

        // Export this run's spans before the execution environment is frozen or
        // torn down. shutdown_tracing() below only runs when the serving loop
        // exits, which for a hosted function is effectively never, so without
        // this the spans are lost.
        //
        // Off the async worker: force_flush blocks until the batch processor
        // drains, and that processor runs on this same runtime, so calling it
        // inline deadlocks on a current-thread runtime and starves a worker on
        // a multi-threaded one.
        let _ = tokio::task::spawn_blocking(telemetry::force_flush_tracing).await;
        response
    });
    let result = lambda_runtime::run(fun).await;

    // Blocking, so off the async worker for the same reason as the
    // per-invocation flush above.
    let _ = tokio::task::spawn_blocking(telemetry::shutdown_tracing).await;
    result?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::select_round_robin;

    fn pick(groups: Vec<Vec<i128>>, cap: usize) -> Vec<i128> {
        select_round_robin(groups, cap, |due| *due)
    }

    #[test]
    fn takes_one_from_each_group_in_turn() {
        assert_eq!(
            pick(vec![vec![1, 4, 5], vec![2, 6], vec![3]], 10),
            vec![1, 2, 3, 4, 6, 5]
        );
    }

    #[test]
    fn stops_at_the_cap() {
        assert_eq!(pick(vec![vec![1, 2, 3, 4], vec![5, 6]], 3), vec![1, 5, 2]);
    }

    #[test]
    fn longest_waiting_group_goes_first() {
        // The third group's oldest item is the oldest overall, so it gets the
        // first slot even though the first group has more items.
        assert_eq!(pick(vec![vec![5, 6, 7], vec![9], vec![2]], 2), vec![2, 5]);
    }

    #[test]
    fn orders_items_within_a_group() {
        assert_eq!(pick(vec![vec![3, 1, 2]], 2), vec![1, 2]);
    }

    #[test]
    fn empty_groups_and_zero_cap() {
        assert_eq!(pick(vec![vec![], vec![1]], 5), vec![1]);
        assert_eq!(pick(vec![vec![1]], 0), Vec::<i128>::new());
    }
}
