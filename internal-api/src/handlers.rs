//! Handlers shared by every cloud. Each call goes to the backend selected in
//! [`crate::runtime`]; see there for why that is not a Cargo feature.

#[allow(unused_imports)]
use crate::api_common::{self, DatabaseQuery};
use crate::get_param;
use anyhow::{anyhow, Result};
use axum::response::{IntoResponse, Response};
use env_defs::CloudProvider;
use log::info;
use serde_json::{json, Value};
use std::future::Future;

pub async fn with_workload_account<F, T>(workload_account: String, future: F) -> T
where
    F: Future<Output = T>,
{
    on_cloud!(
        aws => crate::aws_handlers::with_workload_account(workload_account, future).await,
        azure => crate::azure_handlers::with_workload_account(workload_account, future).await,
    )
}

pub async fn with_publish_scope<F, T>(
    resource_type: String,
    resource_name: String,
    track: Option<String>,
    future: F,
) -> T
where
    F: Future<Output = T>,
{
    on_cloud!(
        aws => crate::aws_handlers::with_publish_scope(resource_type, resource_name, track, future).await,
        azure => crate::azure_handlers::with_publish_scope(resource_type, resource_name, track, future).await,
    )
}

/// The bucket (AWS) or storage container (Azure) that holds modules, stacks and providers.
fn modules_bucket() -> Result<String> {
    on_cloud!(
        aws => crate::aws_handlers::get_bucket_name("modules"),
        // MODULE_S3_BUCKET is the env var name for the modules storage container on Azure
        azure => crate::common::get_env_var("MODULE_S3_BUCKET"),
    )
}

/// The bucket (AWS) or storage container (Azure) that holds change records in `region`.
#[allow(unused_variables)]
fn change_records_bucket(region: &str) -> Result<String> {
    on_cloud!(
        aws => crate::aws_handlers::get_bucket_name_for_region("change_records", region),
        azure => crate::common::get_env_var("CHANGE_RECORD_S3_BUCKET"),
    )
}

async fn download_file(bucket: &str, key: &str) -> Result<Response> {
    on_cloud!(
        aws => crate::aws_handlers::download_file(bucket, key).await,
        azure => crate::azure_handlers::download_file(bucket, key).await,
    )
}

async fn download_file_as_string_from_region(
    bucket: &str,
    key: &str,
    region: Option<&str>,
) -> Result<String> {
    on_cloud!(
        aws => crate::aws_handlers::download_file_as_string_from_region(bucket, key, region).await,
        azure => crate::azure_handlers::download_file_as_string_from_region(bucket, key, region).await,
    )
}

pub async fn describe_deployment(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::describe_deployment_impl(
        b,
        payload,
        q::get_deployment_and_dependents_query
    )
    .await)
}

pub async fn describe_plan_deployment(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_plan_deployment_impl(
        b,
        payload,
        q::get_plan_deployment_query
    )
    .await)
}

pub async fn get_deployments(payload: &Value) -> Result<Value> {
    with_backend!(
        |b, q| api_common::get_deployments_impl(b, payload, q::get_all_deployments_query).await
    )
}

pub async fn get_modules(payload: &Value) -> Result<Value> {
    with_backend!(
        |b, q| api_common::get_modules_impl(b, payload, q::get_all_latest_modules_query).await
    )
}

pub async fn get_projects(payload: &Value) -> Result<Value> {
    let mut result =
        with_backend!(
            |b, q| api_common::get_projects_impl(b, payload, q::get_all_projects_query).await
        )?;

    // Filter projects based on user access
    let allowed_projects =
        if let Some(allowed) = payload.get("allowed_projects").and_then(|v| v.as_array()) {
            // Projects from JWT claims (preferred method)
            info!("Using allowed_projects from JWT claims");
            allowed
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect::<Vec<String>>()
        } else if payload.get("user_id").is_some() {
            // If user is authenticated but has no allowed_projects claim, they get access to nothing
            // This enforces the JWT as the source of truth
            log::warn!(
            "User authenticated but no allowed_projects claim found - denying access to projects"
        );
            Vec::new()
        } else {
            // No filtering - return all projects (when no auth)
            info!("No user authentication provided - returning all projects");
            return Ok(result);
        };

    if let Some(items) = result.get_mut("Items").and_then(|i| i.as_array_mut()) {
        // Filter the items efficiently
        items.retain(|item| {
            let project_id = item
                .get("project")
                .or_else(|| item.get("project_id"))
                .and_then(|v| v.as_str())
                .unwrap_or_default();

            allowed_projects.contains(&project_id.to_string())
        });
    }

    Ok(result)
}

pub async fn get_stacks(payload: &Value) -> Result<Value> {
    with_backend!(
        |b, q| api_common::get_stacks_impl(b, payload, q::get_all_latest_stacks_query).await
    )
}

pub async fn get_providers(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_providers_impl(
        b,
        payload,
        q::get_all_latest_providers_query
    )
    .await)
}

pub async fn get_policies(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_policies_impl(b, payload, q::get_all_policies_query).await)
}

pub async fn get_policy_version(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_policy_version_impl(b, payload, q::get_policy_query).await)
}

pub async fn get_module_version(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_module_version_impl(
        b,
        payload,
        q::get_module_version_query
    )
    .await)
}

pub async fn get_module_download_url(payload: &Value) -> Result<Response> {
    let module_version = with_backend!(|b, q| api_common::get_module_version_impl(
        b,
        payload,
        q::get_module_version_query
    )
    .await)?;
    let s3_key = module_version
        .get("s3_key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Module has no s3_key"))?;

    let bucket = modules_bucket()?;

    log::info!(
        "Downloading module from bucket: {}, key: {}",
        bucket,
        s3_key
    );
    download_file(&bucket, s3_key).await.map_err(|e| {
        log::error!("Failed to download module {}: {:?}", s3_key, e);
        e
    })
}

pub async fn get_provider_version(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_provider_version_impl(
        b,
        payload,
        q::get_provider_version_query
    )
    .await)
}

pub async fn get_provider_download_url(payload: &Value) -> Result<Response> {
    let provider_version = with_backend!(|b, q| api_common::get_provider_version_impl(
        b,
        payload,
        q::get_provider_version_query
    )
    .await)?;
    let s3_key = provider_version
        .get("s3_key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Provider has no s3_key"))?;

    // Providers are stored in the modules bucket
    let bucket = modules_bucket()?;

    log::info!(
        "Downloading provider from bucket: {}, key: {}",
        bucket,
        s3_key
    );
    download_file(&bucket, s3_key).await.map_err(|e| {
        log::error!("Failed to download provider {}: {:?}", s3_key, e);
        e
    })
}

pub async fn get_stack_version(payload: &Value) -> Result<Value> {
    with_backend!(
        |b, q| api_common::get_stack_version_impl(b, payload, q::get_stack_version_query).await
    )
}

pub async fn get_stack_download_url(payload: &Value) -> Result<Response> {
    let stack_version = with_backend!(|b, q| api_common::get_stack_version_impl(
        b,
        payload,
        q::get_stack_version_query
    )
    .await)?;
    let s3_key = stack_version
        .get("s3_key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Stack has no s3_key"))?;

    let bucket = modules_bucket()?;

    download_file(&bucket, s3_key).await
}

pub async fn get_all_versions_for_module(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_all_versions_for_module_impl(
        b,
        payload,
        q::get_all_module_versions_query
    )
    .await)
}

pub async fn get_all_versions_for_stack(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_all_versions_for_stack_impl(
        b,
        payload,
        q::get_all_stack_versions_query
    )
    .await)
}

pub async fn get_deployments_for_module(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_deployments_for_module_impl(
        b,
        payload,
        q::get_deployments_using_module_query
    )
    .await)
}

pub async fn get_deployments_for_module_globally(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_deployments_for_module_globally_impl(
        b,
        payload,
        q::get_global_deployments_using_module_query
    )
    .await)
}

pub async fn get_fleet_deployments(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_fleet_deployments_impl(
        b,
        payload,
        q::get_fleet_deployments_query
    )
    .await)
}

pub async fn get_events(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_events_impl(b, payload, q::get_events_query).await)
}

pub async fn get_change_records(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_change_records_impl(
        b,
        payload,
        q::get_change_records_for_deployment_query
    )
    .await)
}

pub async fn get_change_record(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_change_record_impl(
        b,
        payload,
        q::get_change_records_query
    )
    .await)
}

pub async fn get_deployment_history(payload: &Value) -> Result<Value> {
    with_backend!(|b, q| api_common::get_deployment_history_impl(
        b,
        payload,
        q::get_deployment_history_plans_query,
        q::get_deployment_history_deleted_query
    )
    .await)
}

pub async fn get_change_record_graph(payload: &Value) -> Result<Response> {
    let project = get_param!(payload, "project").to_string();

    with_workload_account(project, async {
        info!("get_change_record_graph payload: {:?}", payload);
        let change_record = match with_backend!(|b, q| api_common::get_change_record_impl(
            b,
            payload,
            q::get_change_records_query
        )
        .await)
        {
            Ok(cr) => cr,
            Err(e) => {
                log::error!("Failed to fetch change record: {:?}", e);
                return Err(e);
            }
        };

        let plan_key = change_record
            .get("plan_raw_json_key")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("Change record has no plan_raw_json_key"))?;

        // Generate graph key based on the plan key format
        // For MUTATE: xxx_mutate_output.json -> xxx_graph.dot
        // For PLAN: xxx_plan_output.json -> xxx_graph.dot
        let graph_key = if plan_key.contains("_mutate_output.json") {
            plan_key.replace("_mutate_output.json", "_graph.dot")
        } else if plan_key.contains("_plan_output.json") {
            plan_key.replace("_plan_output.json", "_graph.dot")
        } else {
            return Err(anyhow!("Unknown plan key format: {}", plan_key));
        };

        // Get region from payload to use correct S3 bucket
        let region = payload
            .get("region")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("Missing region in payload"))?;

        let container_name = change_records_bucket(region)?;

        info!(
            "Fetching plan from container: {}, key: {}",
            container_name, plan_key
        );
        let plan_content =
            download_file_as_string_from_region(&container_name, plan_key, Some(region)).await?;
        info!("Plan content length: {}", plan_content.len());

        info!(
            "Fetching graph from container: {}, key: {}",
            container_name, graph_key
        );
        let graph_content =
            download_file_as_string_from_region(&container_name, &graph_key, Some(region)).await?;
        info!("Graph content length: {}", graph_content.len());
        info!("Graph content preview: {:.500}", graph_content);

        // let graph = json!({}); // Placeholder until tofu is imported
        let graph = graph::process_graph(&plan_content, &graph_content, true, None)
            .map_err(|e| anyhow!("Failed to process graph: {}", e))?;

        info!(
            "Processed graph nodes: {}, edges: {}",
            graph.nodes.len(),
            graph.edges.len()
        );

        Ok((axum::http::StatusCode::OK, axum::Json(graph)).into_response())
    })
    .await
}

pub async fn get_deployment_graph(payload: &Value) -> Result<Response> {
    let project = get_param!(payload, "project");
    with_workload_account(project.to_string(), async {
        info!("get_deployment_graph payload: {:?}", payload);
        let region = get_param!(payload, "region");
        let deployment_id = get_param!(payload, "deployment_id");
        let environment = get_param!(payload, "environment");

        // Get job_id and command from query params (merged into payload)
        let job_id = get_param!(payload, "job_id");

        info!("Using job_id: {} provided in request", job_id);

        // Fetch the change record. MUTATE also reads legacy APPLY/DESTROY records.
        let mut change_record: Option<Value> = None;
        for change_type in ["MUTATE", "APPLY", "DESTROY"] {
            let cr_resp = with_backend!(|b, q| {
                let cr_query = q::get_change_records_query(
                    project,
                    region,
                    environment,
                    deployment_id,
                    job_id,
                    change_type,
                );
                b.query_workload_account(project, "change_records", &cr_query, Some(region))
                    .await
            })?;
            if let Some(record) = cr_resp
                .get("Items")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first())
            {
                change_record = Some(record.clone());
                break;
            }
        }
        let change_record = change_record
            .ok_or_else(|| anyhow!("Change record not found for job_id: {}", job_id))?;

        let plan_key = change_record
            .get("plan_raw_json_key")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("Change record has no plan_raw_json_key"))?;

        let state_key = plan_key.replace("_mutate_output.json", "_state_output.json");
        let graph_key = plan_key.replace("_mutate_output.json", "_graph.dot");

        let container_name = change_records_bucket(region)?;

        info!(
            "Fetching state from container: {}, key: {}",
            container_name, state_key
        );
        let state_content =
            download_file_as_string_from_region(&container_name, &state_key, Some(region)).await?;

        info!(
            "Fetching graph from container: {}, key: {}",
            container_name, graph_key
        );
        let graph_content =
            download_file_as_string_from_region(&container_name, &graph_key, Some(region)).await?;

        // let graph = json!({}); // Placeholder until tofu is imported
        let graph = graph::process_graph(&state_content, &graph_content, true, None)
            .map_err(|e| anyhow!("Failed to process graph: {}", e))?;

        info!(
            "Processed graph nodes: {}, edges: {}",
            graph.nodes.len(),
            graph.edges.len()
        );

        Ok((axum::http::StatusCode::OK, axum::Json(graph)).into_response())
    })
    .await
}

pub async fn deprecate_module(payload: &Value) -> Result<Value> {
    use env_common::interface::GenericCloudHandler;
    use env_common::logic::deprecate_module as deprecate_module_impl;

    let module = get_param!(payload, "module");
    let track = get_param!(payload, "track");
    let version = get_param!(payload, "version");
    let message = payload.get("message").and_then(|v| v.as_str());

    let handler = GenericCloudHandler::default().await;
    let all_regions = handler.get_all_regions().await?;

    with_publish_scope(
        "module".to_string(),
        module.to_string(),
        Some(track.to_string()),
        async {
            deprecate_module_impl(&handler, module, track, version, message, &all_regions).await?;

            info!("Module deprecated successfully in all regions");

            Ok(json!({
                "success": true,
                "message": format!("Module {} version {} in track {} has been deprecated in all regions", module, version, track)
            }))
        },
    )
    .await
}

pub async fn deprecate_stack(payload: &Value) -> Result<Value> {
    use env_common::interface::GenericCloudHandler;
    use env_common::logic::deprecate_stack as deprecate_stack_impl;

    let stack = get_param!(payload, "stack");
    let track = get_param!(payload, "track");
    let version = get_param!(payload, "version");
    let message = payload.get("message").and_then(|v| v.as_str());

    let handler = GenericCloudHandler::default().await;
    let all_regions = handler.get_all_regions().await?;

    with_publish_scope(
        "stack".to_string(),
        stack.to_string(),
        Some(track.to_string()),
        async {
            deprecate_stack_impl(&handler, stack, track, version, message, &all_regions).await?;

            info!("Stack deprecated successfully in all regions");

            Ok(json!({
                "success": true,
                "message": format!("Stack {} version {} in track {} has been deprecated in all regions", stack, version, track)
            }))
        },
    )
    .await
}

/// Promote a module or stack version (`resource_type` "module" or "stack") to
/// another track. Writes only the target track's catalog items, so the publish
/// role is scoped to `to_track`.
pub async fn promote(payload: &Value) -> Result<Value> {
    use env_common::interface::GenericCloudHandler;
    use env_common::logic::{promote_module, promote_stack};

    let resource_type = get_param!(payload, "resource_type");
    let name = get_param!(payload, "name");
    let from_track = get_param!(payload, "from_track");
    let from_version = get_param!(payload, "from_version");
    let to_track = get_param!(payload, "to_track");
    let to_version = get_param!(payload, "to_version");
    let comment = payload.get("comment").and_then(|v| v.as_str());

    let handler = GenericCloudHandler::default().await;

    with_publish_scope(
        resource_type.to_string(),
        name.to_string(),
        Some(to_track.to_string()),
        async {
            match resource_type {
                "module" => {
                    promote_module(
                        &handler,
                        name,
                        from_version,
                        from_track,
                        to_version,
                        to_track,
                        comment,
                    )
                    .await?
                }
                "stack" => {
                    promote_stack(
                        &handler,
                        name,
                        from_version,
                        from_track,
                        to_version,
                        to_track,
                        comment,
                    )
                    .await?
                }
                other => return Err(anyhow!("Cannot promote resource type '{}'", other)),
            }

            info!("{} {} promoted in all regions", resource_type, name);

            Ok(json!({
                "success": true,
                "message": format!(
                    "{} {} {}@{} has been promoted to {}@{} in all regions",
                    resource_type, name, from_version, from_track, to_version, to_track
                )
            }))
        },
    )
    .await
}

pub async fn publish_module(payload: &Value) -> Result<Value> {
    use env_common::interface::GenericCloudHandler;
    use env_defs::ModuleResp;

    let zip_base64 = payload
        .get("zip_base64")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing 'zip_base64' parameter"))?;

    let module_json = payload
        .get("module")
        .ok_or_else(|| anyhow!("Missing 'module' parameter"))?;

    let module: ModuleResp = serde_json::from_value(module_json.clone())
        .map_err(|e| anyhow!("Failed to deserialize module: {}", e))?;

    let handler = GenericCloudHandler::default().await;
    let all_regions = handler.get_all_regions().await?;

    with_publish_scope(
        "module".to_string(),
        module.module.clone(),
        Some(module.track.clone()),
        async {
            env_common::logic::server_publish_module(&handler, &module, zip_base64, &all_regions)
                .await?;

            Ok(json!({
                "status": "success",
                "message": format!("Module {} version {} uploaded", module.module, module.version)
            }))
        },
    )
    .await
}

pub async fn publish_stack(payload: &Value) -> Result<Value> {
    use env_common::interface::GenericCloudHandler;
    use env_defs::ModuleResp;

    let zip_base64 = payload
        .get("zip_base64")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing 'zip_base64' parameter"))?;

    let module_json = payload
        .get("module")
        .ok_or_else(|| anyhow!("Missing 'module' parameter"))?;

    let module: ModuleResp = serde_json::from_value(module_json.clone())
        .map_err(|e| anyhow!("Failed to deserialize stack: {}", e))?;

    let handler = GenericCloudHandler::default().await;
    let all_regions = handler.get_all_regions().await?;

    with_publish_scope(
        "stack".to_string(),
        module.module.clone(),
        Some(module.track.clone()),
        async {
            env_common::logic::server_publish_stack(&handler, &module, zip_base64, &all_regions)
                .await?;

            Ok(json!({
                "status": "success",
                "message": format!("Stack {} version {} uploaded", module.module, module.version)
            }))
        },
    )
    .await
}

pub async fn publish_policy(payload: &Value) -> Result<Value> {
    use env_common::interface::GenericCloudHandler;
    use env_defs::PolicyResp;

    let zip_base64 = payload
        .get("zip_base64")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("Missing 'zip_base64' parameter"))?;

    let policy_json = payload
        .get("policy")
        .ok_or_else(|| anyhow!("Missing 'policy' parameter"))?;

    let policy: PolicyResp = serde_json::from_value(policy_json.clone())
        .map_err(|e| anyhow!("Failed to deserialize policy: {}", e))?;

    let handler = GenericCloudHandler::default().await;
    let all_regions = handler.get_all_regions().await?;

    with_publish_scope("policy".to_string(), policy.policy.clone(), None, async {
        env_common::logic::server_publish_policy(&handler, &policy, zip_base64, &all_regions)
            .await?;

        Ok(json!({
            "status": "success",
            "message": format!("Policy {} version {} uploaded", policy.policy, policy.version)
        }))
    })
    .await
}

/// Handlers that each cloud implements in its own module, forwarded to the selected one.
macro_rules! per_cloud_handlers {
    ($($name:ident),* $(,)?) => {$(
        pub async fn $name(payload: &Value) -> Result<Value> {
            on_cloud!(
                aws => crate::aws_handlers::$name(payload).await,
                azure => crate::azure_handlers::$name(payload).await,
            )
        }
    )*};
}

per_cloud_handlers!(
    generate_presigned_url,
    get_account_costs,
    get_cost_tag_keys,
    get_deployment_cost,
    get_environment_variables,
    get_job_status,
    get_resource_costs,
    insert_db,
    publish_notification,
    read_db,
    read_logs,
    start_runner,
    transact_write,
    upload_file_base64,
    upload_file_url,
);

/// Handlers only the AWS backend has.
macro_rules! aws_only_handlers {
    ($($name:ident),* $(,)?) => {$(
        pub async fn $name(payload: &Value) -> Result<Value> {
            on_cloud!(
                aws => crate::aws_handlers::$name(payload).await,
                azure => {
                    let _ = payload;
                    Err(anyhow!(concat!(stringify!($name), " is not supported on Azure")))
                },
            )
        }
    )*};
}

aws_only_handlers!(download_provider, publish_provider);

pub async fn handle_lambda_invocation(
    axum::extract::Path(_function_name): axum::extract::Path<String>,
    axum::Json(payload): axum::Json<Value>,
) -> impl IntoResponse {
    let project_id = env_common::logic::PROJECT_ID
        .get()
        .cloned()
        .unwrap_or_default();
    let region = env_common::logic::REGION.get().cloned().unwrap_or_default();

    match env_aws_direct::run_function(&None, &payload, &project_id, &region).await {
        Ok(response) => (axum::http::StatusCode::OK, axum::Json(response.payload)).into_response(),
        Err(e) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error": e.to_string()})),
        )
            .into_response(),
    }
}
