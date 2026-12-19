use colored::Colorize;
use env_common::logic::{destroy_infra, driftcheck_infra};
use env_defs::{pretty_print_resource_changes, CloudProvider, ExtraData};

use crate::utils::get_extra_data_from_env;
use log::{error, info};

use crate::run::run_claim_file;
use crate::utils::current_region_handler;
use crate::{follow_driftcheck, follow_execution, ClaimJobStruct};

pub async fn handle_plan(
    environment: &str,
    claim: &str,
    store_files: bool,
    destroy: bool,
    extra_flags: Vec<String>,
) {
    match run_claim_file(
        environment,
        claim,
        "plan",
        store_files,
        destroy,
        true,
        extra_flags,
    )
    .await
    {
        Ok(_) => {}
        Err(e) => {
            eprintln!("Plan failed: {}", e);
            std::process::exit(1);
        }
    }
}

pub async fn handle_driftcheck(deployment_id: &str, environment: &str, remediate: bool) {
    let handler = current_region_handler().await;
    let user_id = match handler.get_user_id().await {
        Ok(user_id) => user_id,
        Err(e) => {
            error!("Failed to get user id for drift check: {}", e);
            std::process::exit(1);
        }
    };
    let (job_id, region) = match driftcheck_infra(
        &handler,
        deployment_id,
        environment,
        remediate,
        ExtraData::None,
        env_defs::Initiator::Reconciler(user_id),
    )
    .await
    {
        Ok(result) => result,
        Err(e) => {
            error!("Failed to request drift check: {}", e);
            std::process::exit(1);
        }
    };
    info!("Successfully requested drift check (job id: {})", job_id);

    let short_job = job_id.split('/').last().unwrap_or(&job_id);
    println!(
        "Checking drift for {} in {} ({})...",
        deployment_id.cyan().bold(),
        environment.cyan().bold(),
        short_job.dimmed()
    );

    let job = ClaimJobStruct {
        job_id,
        deployment_id: deployment_id.to_string(),
        environment: environment.to_string(),
        region,
    };

    let outcome = match follow_driftcheck(&job, remediate).await {
        Ok(outcome) => outcome,
        Err(e) => {
            error!("Drift check failed: {}", e);
            std::process::exit(1);
        }
    };

    let drifted: Vec<_> = outcome
        .resource_changes
        .iter()
        .filter(|c| c.action != env_defs::ResourceAction::NoOp)
        .cloned()
        .collect();

    if drifted.is_empty() {
        println!(
            "\n{} {} ({})",
            "✓".green().bold(),
            "No drift detected".green().bold(),
            deployment_id
        );
    } else {
        println!(
            "\n{} {} ({})",
            "!".yellow().bold(),
            "Drift detected".yellow().bold(),
            deployment_id
        );
        println!("\n{}", pretty_print_resource_changes(&drifted));
        std::process::exit(2);
    }
}

pub async fn handle_apply(
    environment: &str,
    claim: &str,
    store_files: bool,
    follow: bool,
    extra_flags: Vec<String>,
) {
    match run_claim_file(
        environment,
        claim,
        "apply",
        store_files,
        false,
        follow,
        extra_flags,
    )
    .await
    {
        Ok(_) => {
            info!("Successfully applied claim");
        }
        Err(e) => {
            error!("Failed to apply claim: {}", e);
            std::process::exit(1);
        }
    };
}

pub async fn handle_destroy(
    deployment_id: &str,
    environment: &str,
    version: Option<&str>,
    store_files: bool,
    follow: bool,
    extra_flags: Vec<String>,
) {
    let handler = current_region_handler().await;

    // Warn if user wants to store files but opted out of following
    if store_files && !follow {
        eprintln!(
            "Warning: --store-files requires streaming progress (don't pass --no-follow). Files will not be stored."
        );
    }

    let job_id = match destroy_infra(
        &handler,
        deployment_id,
        environment,
        get_extra_data_from_env(),
        version,
        extra_flags,
    )
    .await
    {
        Ok(job_id) => {
            info!(
                "Successfully requested destroying deployment: {}",
                deployment_id
            );
            job_id
        }
        Err(e) => {
            error!(
                "Failed to request destroying deployment {}: {}",
                deployment_id, e
            );
            std::process::exit(1);
        }
    };

    if follow {
        let job_structs = vec![ClaimJobStruct {
            job_id,
            deployment_id: deployment_id.to_string(),
            environment: environment.to_string(),
            region: handler.get_region().to_string(),
        }];

        match follow_execution(&job_structs, "destroy").await {
            Ok(tables) => {
                info!("Successfully followed destroy operation");

                if store_files {
                    tokio::fs::write("overview.txt", tables.overview)
                        .await
                        .expect("Failed to write overview file");
                    println!("Overview written to overview.txt");

                    tokio::fs::write("std_output.txt", tables.std_output)
                        .await
                        .expect("Failed to write std output file");
                    println!("Std output written to std_output.txt");
                }
            }
            Err(e) => {
                error!("Failed to follow destroy operation: {}", e);
                std::process::exit(1);
            }
        }
    }
}
