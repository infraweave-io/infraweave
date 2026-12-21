use aws_sdk_sts::types::Credentials;
use env_defs::{
    get_change_record_identifier, get_deployment_identifier, get_event_identifier,
    get_module_identifier, get_policy_identifier, CloudHandlerError, GenericFunctionResponse,
};
use env_utils::{get_epoch, zero_pad_semver};
use serde_json::{json, Value};

// Helper function to provide user-friendly error messages for AWS credential issues
pub(crate) fn format_credential_error(e: &anyhow::Error) -> anyhow::Error {
    let error_display = format!("{}", e);
    let error_debug = format!("{:?}", e);

    // Build a string representation of the entire error chain
    let mut error_chain = error_display.clone();
    let mut current_error: Option<&dyn std::error::Error> = e.source();
    while let Some(source) = current_error {
        error_chain.push_str(&format!(" -> {}", source));
        current_error = source.source();
    }

    // Check for common credential-related errors in the chain
    if error_chain.contains("ForbiddenException") || error_debug.contains("ForbiddenException") {
        return anyhow::anyhow!(
            "Authentication error: Access denied. Your AWS session may have expired.\n\
            Please refresh your credentials (e.g., run 'aws sso login --profile <profile>')\n\
            Tip: Run with --verbose flag to see detailed AWS SDK logs"
        );
    }

    if error_chain.contains("ExpiredToken") || error_chain.contains("TokenRefreshRequired") {
        return anyhow::anyhow!(
            "Authentication error: AWS session has expired.\n\
            Please refresh your credentials (e.g., run 'aws sso login --profile <profile>')\n\
            Tip: Run with --verbose flag to see detailed AWS SDK logs"
        );
    }

    if error_chain.contains("InvalidClientTokenId") {
        return anyhow::anyhow!(
            "Authentication error: Invalid AWS credentials. Please check your AWS_PROFILE and credentials configuration."
        );
    }

    if error_chain.contains("NoCredentialsError") || error_chain.contains("CredentialsNotLoaded") {
        return anyhow::anyhow!(
            "Authentication error: AWS credentials not found.\n\
            Please set AWS_PROFILE or configure your AWS credentials.\n\
            Tip: Run with --verbose flag to see detailed AWS SDK logs"
        );
    }

    // Check for dispatch failure - in AWS STS context, this almost always means credential issues
    if error_display.contains("dispatch failure") {
        return anyhow::anyhow!(
            "Authentication error: Failed to authenticate with AWS. Your session may have expired or is invalid.\n\
            Please refresh your credentials (e.g., run 'aws sso login --profile <profile>')\n\
            Tip: Run with --verbose flag to see detailed AWS SDK logs"
        );
    }

    // If we don't recognize the specific error, provide a generic but cleaner message
    if error_chain.contains("credentials") || error_chain.contains("Credentials") {
        return anyhow::anyhow!(
            "Authentication error: Failed to load AWS credentials. Please check your AWS configuration and ensure your session is active.\n\
            Tip: Run with --verbose flag to see detailed AWS SDK logs"
        );
    }

    // Return original error if it's not credential-related
    anyhow::anyhow!("{:#}", e)
}

pub async fn get_project_id() -> Result<String, anyhow::Error> {
    // Local mode - return dummy account ID
    Ok("000000000000".to_string())
}

pub async fn get_user_id() -> Result<String, anyhow::Error> {
    // Local mode - return dummy user ID
    Ok("arn:aws:iam::000000000000:user/local-user".to_string())
}

pub async fn assume_role(
    role_arn: &str,
    session_name: &str,
    duration_seconds: i32,
) -> Result<Credentials, anyhow::Error> {
    let shared_config = crate::direct_impl::get_aws_config(None).await;
    let client = aws_sdk_sts::Client::new(&shared_config);

    let resp = client
        .assume_role()
        .role_arn(role_arn)
        .role_session_name(session_name)
        .duration_seconds(duration_seconds)
        .send()
        .await
        .map_err(|e| format_credential_error(&anyhow::Error::new(e)))?;

    let creds = resp.credentials().unwrap().clone();

    Ok(creds)
}

#[allow(dead_code)]
fn get_s3_client(config: &aws_config::SdkConfig) -> aws_sdk_s3::Client {
    let mut builder = aws_sdk_s3::config::Builder::from(config);
    if std::env::var("AWS_S3_FORCE_PATH_STYLE")
        .map(|v| v == "true")
        .unwrap_or(false)
    {
        builder = builder.force_path_style(true);
    }
    aws_sdk_s3::Client::from_conf(builder.build())
}

async fn get_s3_client_direct(region: &str) -> aws_sdk_s3::Client {
    use aws_sdk_s3::config::{BehaviorVersion, Credentials, Region};

    if let Some(endpoint) = env_utils::runtime_env::s3_endpoint() {
        // Local development mode - use MinIO/custom endpoint
        eprintln!("Local mode: Using S3 endpoint {}", endpoint);

        let credentials = Credentials::new(
            std::env::var("AWS_ACCESS_KEY_ID").unwrap_or_else(|_| "minio".to_string()),
            std::env::var("AWS_SECRET_ACCESS_KEY").unwrap_or_else(|_| "minio123".to_string()),
            None,
            None,
            "local",
        );

        let config_builder = aws_sdk_s3::Config::builder()
            .behavior_version(BehaviorVersion::latest())
            .credentials_provider(credentials)
            .region(Region::new(region.to_string()))
            .force_path_style(true)
            .endpoint_url(endpoint);

        aws_sdk_s3::Client::from_conf(config_builder.build())
    } else {
        // Production mode - use central-assumed credentials when initialized.
        let config = crate::direct_impl::get_aws_config(Some(region)).await;
        get_s3_client(&config)
    }
}

pub async fn run_function(
    _function_endpoint: &Option<String>,
    payload: &Value,
    project_id: &str,
    region: &str,
) -> Result<GenericFunctionResponse, CloudHandlerError> {
    use crate::direct_impl::{
        get_environment_variables_direct, get_runner_job_status, insert_db_direct,
        publish_notification_direct, read_db_direct, read_logs_direct, start_runner_cross_account,
        transact_write_direct,
    };
    use crate::utils::get_bucket_name_for_region;
    use aws_sdk_s3::primitives::ByteStream;
    use base64::Engine;

    let event = payload
        .get("event")
        .and_then(|e| e.as_str())
        .ok_or_else(|| CloudHandlerError::OtherError("Missing event field".to_string()))?;

    match event {
        "read_db" => {
            let table = payload
                .get("table")
                .and_then(|t| t.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing table field".to_string()))?;
            let query = payload
                .get("data")
                .and_then(|d| d.get("query"))
                .ok_or_else(|| CloudHandlerError::OtherError("Missing query field".to_string()))?;

            match read_db_direct(table, query, Some(region)).await {
                Ok(data) => Ok(GenericFunctionResponse { payload: data }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct DB read failed: {}",
                    e
                ))),
            }
        }
        "get_job_status" => {
            let job_id = payload
                .get("data")
                .and_then(|d| d.get("job_id"))
                .and_then(|j| j.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing job_id field".to_string()))?;

            if std::env::var("TEST_MODE").is_ok() {
                return Ok(GenericFunctionResponse {
                    payload: serde_json::to_value(env_defs::JobStatus {
                        job_id: job_id.to_string(),
                        is_running: job_id.starts_with("running-"),
                    })
                    .map_err(|e| {
                        CloudHandlerError::OtherError(format!(
                            "Failed to serialize job status: {}",
                            e
                        ))
                    })?,
                });
            }

            match get_runner_job_status(job_id, project_id, region).await {
                Ok(data) => {
                    let status = data
                        .get("status")
                        .and_then(|s| s.as_str())
                        .unwrap_or("UNKNOWN");
                    let is_running = matches!(
                        status,
                        "PROVISIONING" | "PENDING" | "ACTIVATING" | "RUNNING"
                    );

                    Ok(GenericFunctionResponse {
                        payload: serde_json::to_value(env_defs::JobStatus {
                            job_id: job_id.to_string(),
                            is_running,
                        })
                        .map_err(|e| {
                            CloudHandlerError::OtherError(format!(
                                "Failed to serialize job status: {}",
                                e
                            ))
                        })?,
                    })
                }
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct get_job_status failed: {}",
                    e
                ))),
            }
        }
        "read_logs" => {
            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;
            let job_id = data
                .get("job_id")
                .and_then(|j| j.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing job_id field".to_string()))?;
            let next_token = data.get("next_token").and_then(|t| t.as_str());
            let limit = data.get("limit").and_then(|l| l.as_i64()).map(|l| l as i32);

            match read_logs_direct(job_id, project_id, region, next_token, limit).await {
                Ok(data) => Ok(GenericFunctionResponse { payload: data }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct read_logs failed: {}",
                    e
                ))),
            }
        }
        "start_runner" => {
            if std::env::var("TEST_MODE").is_ok() {
                return Ok(GenericFunctionResponse {
                    payload: json!({ "job_id": "running-test-job-id" }),
                });
            }

            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;

            match start_runner_cross_account(data).await {
                Ok(data) => Ok(GenericFunctionResponse { payload: data }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct start_runner failed: {}",
                    e
                ))),
            }
        }
        "get_environment_variables" => match get_environment_variables_direct() {
            Ok(data) => Ok(GenericFunctionResponse { payload: data }),
            Err(e) => Err(CloudHandlerError::OtherError(format!(
                "Direct get_environment_variables failed: {}",
                e
            ))),
        },
        "generate_presigned_url" => {
            use aws_sdk_s3::presigning::PresigningConfig;
            use std::time::Duration;

            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;
            let key = data
                .get("key")
                .and_then(|k| k.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing key field".to_string()))?;
            let bucket = data
                .get("bucket_name")
                .and_then(|b| b.as_str())
                .ok_or_else(|| {
                    CloudHandlerError::OtherError("Missing bucket_name field".to_string())
                })?;

            let actual_bucket =
                get_bucket_name_for_region(bucket, region).unwrap_or_else(|_| bucket.to_string());

            let client = get_s3_client_direct(region).await;

            let presigning_config = PresigningConfig::builder()
                .expires_in(Duration::from_secs(60))
                .build()
                .map_err(|e| {
                    CloudHandlerError::OtherError(format!(
                        "Failed to build presigning config: {}",
                        e
                    ))
                })?;

            let presigned_request = client
                .get_object()
                .bucket(&actual_bucket)
                .key(key)
                .presigned(presigning_config)
                .await
                .map_err(|e| {
                    CloudHandlerError::OtherError(format!(
                        "Failed to generate presigned URL: {}",
                        e
                    ))
                })?;

            let url = presigned_request.uri().to_string();
            Ok(GenericFunctionResponse {
                payload: json!({ "url": url }),
            })
        }
        "upload_file_base64" => {
            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;
            let key = data
                .get("key")
                .and_then(|k| k.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing key field".to_string()))?;
            let bucket = data
                .get("bucket_name")
                .and_then(|b| b.as_str())
                .ok_or_else(|| {
                    CloudHandlerError::OtherError("Missing bucket_name field".to_string())
                })?;
            let base64_content = data
                .get("base64_content")
                .and_then(|c| c.as_str())
                .ok_or_else(|| {
                    CloudHandlerError::OtherError("Missing base64_content field".to_string())
                })?;

            let actual_bucket =
                get_bucket_name_for_region(bucket, region).unwrap_or_else(|_| bucket.to_string());
            log::info!(
                "Uploading {} to {}/{} (region: {})",
                key,
                actual_bucket,
                bucket,
                region
            );

            let bytes = base64::engine::general_purpose::STANDARD
                .decode(base64_content)
                .map_err(|e| {
                    CloudHandlerError::OtherError(format!("Failed to decode base64: {}", e))
                })?;

            let client = get_s3_client_direct(region).await;

            client
                .put_object()
                .bucket(&actual_bucket)
                .key(key)
                .body(ByteStream::from(bytes))
                .send()
                .await
                .map_err(|e| {
                    log::error!("Failed to upload {} to S3: {:?}", key, e);
                    CloudHandlerError::OtherError(format!("Failed to upload to S3: {:?}", e))
                })?;

            log::info!("Successfully uploaded {} to S3", key);
            Ok(GenericFunctionResponse {
                payload: json!({ "success": true, "key": key, "bucket": actual_bucket }),
            })
        }
        "upload_file_url" => {
            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;
            let key = data
                .get("key")
                .and_then(|k| k.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing key field".to_string()))?;
            let bucket = data
                .get("bucket_name")
                .and_then(|b| b.as_str())
                .ok_or_else(|| {
                    CloudHandlerError::OtherError("Missing bucket_name field".to_string())
                })?;
            let url = data
                .get("url")
                .and_then(|u| u.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing url field".to_string()))?;

            let actual_bucket =
                get_bucket_name_for_region(bucket, region).unwrap_or_else(|_| bucket.to_string());
            log::info!(
                "Downloading from {} and uploading to {}/{}",
                url,
                actual_bucket,
                key
            );

            let bytes = crate::direct_impl::fetch_url(url).await.map_err(|e| {
                CloudHandlerError::OtherError(format!("Failed to download from URL: {}", e))
            })?;

            let client = get_s3_client_direct(region).await;

            client
                .put_object()
                .bucket(&actual_bucket)
                .key(key)
                .body(ByteStream::from(bytes))
                .send()
                .await
                .map_err(|e| {
                    log::error!("Failed to upload {} to S3: {:?}", key, e);
                    CloudHandlerError::OtherError(format!("Failed to upload to S3: {:?}", e))
                })?;

            log::info!("Successfully uploaded {} to S3", key);
            Ok(GenericFunctionResponse {
                payload: json!({ "success": true, "key": key, "bucket": actual_bucket }),
            })
        }
        "download_file" => {
            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;
            let key = data
                .get("key")
                .and_then(|k| k.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing key field".to_string()))?;
            let bucket = data
                .get("bucket_name")
                .and_then(|b| b.as_str())
                .ok_or_else(|| {
                    CloudHandlerError::OtherError("Missing bucket_name field".to_string())
                })?;

            let actual_bucket =
                get_bucket_name_for_region(bucket, region).unwrap_or_else(|_| bucket.to_string());

            log::info!(
                "Downloading {} from bucket {} (resolved to {})",
                key,
                bucket,
                actual_bucket
            );

            let client = get_s3_client_direct(region).await;

            match client
                .get_object()
                .bucket(&actual_bucket)
                .key(key)
                .send()
                .await
            {
                Ok(response) => {
                    let bytes = response
                        .body
                        .collect()
                        .await
                        .map_err(|e| {
                            CloudHandlerError::OtherError(format!(
                                "Failed to read S3 object body: {}",
                                e
                            ))
                        })?
                        .into_bytes();

                    let base64_content =
                        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes);

                    Ok(GenericFunctionResponse {
                        payload: json!({ "content": base64_content }),
                    })
                }
                Err(e) => {
                    log::error!("Failed to download {}/{}: {:?}", actual_bucket, key, e);
                    Err(CloudHandlerError::OtherError(format!(
                        "Failed to download from S3: {}",
                        e
                    )))
                }
            }
        }
        "transact_write" => {
            let items = payload
                .get("items")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing items field".to_string()))?;

            match transact_write_direct(items, Some(region)).await {
                Ok(data) => Ok(GenericFunctionResponse { payload: data }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct transact_write failed: {}",
                    e
                ))),
            }
        }
        "insert_db" => {
            let table = payload
                .get("table")
                .and_then(|t| t.as_str())
                .ok_or_else(|| CloudHandlerError::OtherError("Missing table field".to_string()))?;
            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;

            match insert_db_direct(table, data, Some(region)).await {
                Ok(data) => Ok(GenericFunctionResponse { payload: data }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct insert_db failed: {}",
                    e
                ))),
            }
        }
        "bootstrap_tables" => {
            if std::env::var("TEST_MODE").is_err() {
                return Err(CloudHandlerError::OtherError(
                    "bootstrap_tables is only supported in TEST_MODE".to_string(),
                ));
            }

            let dynamodb_endpoint = std::env::var("DYNAMODB_ENDPOINT")
                .or_else(|_| std::env::var("AWS_ENDPOINT_URL_DYNAMODB"))
                .map_err(|_| {
                    CloudHandlerError::OtherError(
                        "DYNAMODB_ENDPOINT or AWS_ENDPOINT_URL_DYNAMODB must be set".to_string(),
                    )
                })?;

            match crate::local_bootstrap::bootstrap_dynamodb_tables(&dynamodb_endpoint, region)
                .await
            {
                Ok(_) => Ok(GenericFunctionResponse {
                    payload: json!({ "status": "success" }),
                }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct bootstrap_tables failed: {}",
                    e
                ))),
            }
        }
        "bootstrap_buckets" => {
            if std::env::var("TEST_MODE").is_err() {
                return Err(CloudHandlerError::OtherError(
                    "bootstrap_buckets is only supported in TEST_MODE".to_string(),
                ));
            }

            let s3_endpoint = std::env::var("MINIO_ENDPOINT")
                .or_else(|_| std::env::var("AWS_ENDPOINT_URL_S3"))
                .map_err(|_| {
                    CloudHandlerError::OtherError(
                        "MINIO_ENDPOINT or AWS_ENDPOINT_URL_S3 must be set".to_string(),
                    )
                })?;

            match crate::local_bootstrap::create_s3_buckets(&s3_endpoint, region).await {
                Ok(_) => Ok(GenericFunctionResponse {
                    payload: json!({ "status": "success" }),
                }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct bootstrap_buckets failed: {}",
                    e
                ))),
            }
        }
        "publish_notification" => {
            let data = payload
                .get("data")
                .ok_or_else(|| CloudHandlerError::OtherError("Missing data field".to_string()))?;
            let message_value = data.get("message").ok_or_else(|| {
                CloudHandlerError::OtherError("Missing message field".to_string())
            })?;
            let message = match message_value {
                Value::String(s) => s.clone(),
                other => serde_json::to_string(other).map_err(|e| {
                    CloudHandlerError::OtherError(format!("Failed to serialize message: {}", e))
                })?,
            };
            let subject = data
                .get("subject")
                .and_then(|s| s.as_str())
                .unwrap_or("Unkown Subject");

            match publish_notification_direct(&message, Some(subject)).await {
                Ok(data) => Ok(GenericFunctionResponse { payload: data }),
                Err(e) => Err(CloudHandlerError::OtherError(format!(
                    "Direct publish_notification failed: {}",
                    e
                ))),
            }
        }
        _ => Err(CloudHandlerError::OtherError(format!(
            "Unknown event type: {}",
            event
        ))),
    }
}

pub async fn read_db(
    function_endpoint: &Option<String>,
    table: &str,
    query: &Value,
    project_id: &str,
    region: &str,
) -> Result<GenericFunctionResponse, CloudHandlerError> {
    let full_query = env_defs::read_db_event(table, query);
    run_function(function_endpoint, &full_query, project_id, region).await
}

#[allow(dead_code)]
pub async fn start_runner(event: &Value) -> Result<Value, anyhow::Error> {
    let payload = event
        .get("data")
        .ok_or_else(|| anyhow::anyhow!("Missing data"))?;

    let shared_config = crate::direct_impl::get_aws_config(None).await;
    let client = aws_sdk_ecs::Client::new(&shared_config);

    let ecs_cluster_name = std::env::var("ECS_CLUSTER_NAME")
        .map_err(|_| anyhow::anyhow!("ECS_CLUSTER_NAME not set"))?;
    let ecs_task_definition = std::env::var("ECS_TASK_DEFINITION")
        .map_err(|_| anyhow::anyhow!("ECS_TASK_DEFINITION not set"))?;

    let subnet_id = std::env::var("SUBNET_ID").map_err(|_| anyhow::anyhow!("SUBNET_ID not set"))?;
    let security_group_id = std::env::var("SECURITY_GROUP_ID")
        .map_err(|_| anyhow::anyhow!("SECURITY_GROUP_ID not set"))?;

    let cpu = payload.get("cpu").and_then(|v| v.as_str()).unwrap_or("256");
    let memory = payload
        .get("memory")
        .and_then(|v| v.as_str())
        .unwrap_or("512");

    let runner_container = {
        let builder = aws_sdk_ecs::types::ContainerOverride::builder()
            .name("runner")
            .cpu(cpu.parse::<i32>()?)
            .memory(memory.parse::<i32>()?)
            .environment(
                aws_sdk_ecs::types::KeyValuePair::builder()
                    .name("PAYLOAD")
                    .value(serde_json::to_string(payload)?)
                    .build(),
            );

        // Propagate the caller's trace context so the runner's spans join the
        // same trace (internal-api / reconciler) instead of starting a new one.
        #[cfg(feature = "otel")]
        let builder = match env_utils::otel_tracing::current_traceparent() {
            Some(traceparent) => builder.environment(
                aws_sdk_ecs::types::KeyValuePair::builder()
                    .name("TRACE_ID")
                    .value(traceparent)
                    .build(),
            ),
            None => builder,
        };

        builder.build()
    };

    let res = client
        .run_task()
        .cluster(ecs_cluster_name)
        .task_definition(ecs_task_definition)
        .launch_type(aws_sdk_ecs::types::LaunchType::Fargate)
        .overrides(
            aws_sdk_ecs::types::TaskOverride::builder()
                .cpu(cpu)
                .memory(memory)
                .container_overrides(runner_container)
                .build(),
        )
        .network_configuration(
            aws_sdk_ecs::types::NetworkConfiguration::builder()
                .awsvpc_configuration(
                    aws_sdk_ecs::types::AwsVpcConfiguration::builder()
                        .subnets(subnet_id)
                        .security_groups(security_group_id)
                        .assign_public_ip(aws_sdk_ecs::types::AssignPublicIp::Enabled)
                        .build()
                        .map_err(|e| anyhow::anyhow!(e))?,
                )
                .build(),
        )
        .propagate_tags(aws_sdk_ecs::types::PropagateTags::TaskDefinition)
        .count(1)
        .send()
        .await?;

    println!("res: {:?}", res);

    let job_id = res
        .tasks
        .as_ref()
        .and_then(|t| t.first())
        .and_then(|t| t.task_arn.as_ref())
        .map(|arn| arn.split('/').next_back().unwrap_or(arn))
        .ok_or_else(|| anyhow::anyhow!("Failed to retrieve task details"))?;

    Ok(json!({ "job_id": job_id }))
}

pub fn get_latest_module_version_query(module: &str, track: &str) -> Value {
    _get_latest_module_version_query("LATEST_MODULE", module, track)
}

pub fn get_latest_stack_version_query(stack: &str, track: &str) -> Value {
    _get_latest_module_version_query("LATEST_STACK", stack, track)
}

pub fn get_latest_provider_version_query(provider: &str) -> Value {
    _get_latest_provider_version_query("LATEST_PROVIDER", provider)
}

fn _get_latest_module_version_query(pk: &str, module: &str, track: &str) -> Value {
    let sk: String = format!("MODULE#{}", get_module_identifier(module, track));
    json!({
        "KeyConditionExpression": "PK = :latest AND SK = :sk",
        "ExpressionAttributeValues": {":latest": pk, ":sk": sk},
        "Limit": 1,
    })
}

fn _get_latest_provider_version_query(pk: &str, provider: &str) -> Value {
    let sk: String = format!("PROVIDER#{}", provider);
    json!({
        "KeyConditionExpression": "PK = :latest AND SK = :sk",
        "ExpressionAttributeValues": {":latest": pk, ":sk": sk},
        "Limit": 1,
    })
}

pub fn get_all_latest_modules_query(
    track: &str,
    include_deprecated: bool,
    include_dev000: bool,
) -> Value {
    _get_all_latest_modules_query("LATEST_MODULE", track, include_deprecated, include_dev000)
}

pub fn get_all_latest_stacks_query(
    track: &str,
    include_deprecated: bool,
    include_dev000: bool,
) -> Value {
    _get_all_latest_modules_query("LATEST_STACK", track, include_deprecated, include_dev000)
}

pub fn get_all_latest_providers_query() -> Value {
    _get_all_latest_providers_query("LATEST_PROVIDER")
}

fn _get_all_latest_modules_query(
    pk: &str,
    track: &str,
    include_deprecated: bool,
    include_dev000: bool,
) -> Value {
    let mut query = if track.is_empty() {
        json!({
            "KeyConditionExpression": "PK = :latest",
            "ExpressionAttributeValues": {":latest": pk},
        })
    } else {
        json!({
            "KeyConditionExpression": "PK = :latest and begins_with(SK, :track)",
            "ExpressionAttributeValues": {":latest": pk, ":track": format!("MODULE#{}::", track)},
        })
    };

    let mut filters = Vec::new();

    if !include_deprecated {
        filters.push("attribute_not_exists(deprecated) OR deprecated = :false");
    }

    if !include_dev000 {
        filters.push("NOT begins_with(version, :dev_prefix)");
    }

    if !filters.is_empty() {
        if let Some(obj) = query.as_object_mut() {
            // Better join logic:
            let filter_expression = filters
                .iter()
                .map(|f| format!("({})", f))
                .collect::<Vec<_>>()
                .join(" AND ");
            obj.insert("FilterExpression".to_string(), json!(filter_expression));

            if let Some(vals) = obj
                .get_mut("ExpressionAttributeValues")
                .and_then(|v| v.as_object_mut())
            {
                if !include_deprecated {
                    vals.insert(":false".to_string(), json!(false));
                }
                if !include_dev000 {
                    vals.insert(":dev_prefix".to_string(), json!("0.0.0-dev"));
                }
            }
        }
    }

    query
}

fn _get_all_latest_providers_query(pk: &str) -> Value {
    json!({
        "KeyConditionExpression": "PK = :latest",
        "ExpressionAttributeValues": {":latest": pk},
    })
}

pub fn get_all_module_versions_query(
    module: &str,
    track: &str,
    include_deprecated: bool,
    include_dev000: bool,
) -> Value {
    _get_all_module_versions_query(module, track, include_deprecated, include_dev000)
}

pub fn get_all_stack_versions_query(
    stack: &str,
    track: &str,
    include_deprecated: bool,
    include_dev000: bool,
) -> Value {
    _get_all_module_versions_query(stack, track, include_deprecated, include_dev000)
}

fn _get_all_module_versions_query(
    module: &str,
    track: &str,
    include_deprecated: bool,
    include_dev000: bool,
) -> Value {
    log::info!("_get_all_module_versions_query: module={}, track={}, include_deprecated={}, include_dev000={}", module, track, include_deprecated, include_dev000);
    let id: String = format!("MODULE#{}", get_module_identifier(module, track));
    let mut query = json!({
        "KeyConditionExpression": "PK = :module AND begins_with(SK, :sk)",
        "ExpressionAttributeValues": {":module": id, ":sk": "VERSION#"},
        "ScanIndexForward": false,
    });

    let mut filters = Vec::new();

    if !include_deprecated {
        filters.push("attribute_not_exists(deprecated) OR deprecated = :false");
    }

    if !include_dev000 {
        filters.push("NOT begins_with(version, :dev_prefix)");
    }

    if !filters.is_empty() {
        if let Some(obj) = query.as_object_mut() {
            let filter_expression = filters
                .iter()
                .map(|f| format!("({})", f))
                .collect::<Vec<_>>()
                .join(" AND ");
            obj.insert("FilterExpression".to_string(), json!(filter_expression));

            if let Some(vals) = obj
                .get_mut("ExpressionAttributeValues")
                .and_then(|v| v.as_object_mut())
            {
                if !include_deprecated {
                    vals.insert(":false".to_string(), json!(false));
                }
                if !include_dev000 {
                    vals.insert(":dev_prefix".to_string(), json!("0.0.0-dev"));
                }
            }
        }
    }

    query
}

pub fn get_module_version_query(module: &str, track: &str, version: &str) -> Value {
    let id: String = format!("MODULE#{}", get_module_identifier(module, track));
    let version_id = format!("VERSION#{}", zero_pad_semver(version, 3).unwrap());
    json!({
        "KeyConditionExpression": "PK = :module AND SK = :sk",
        "ExpressionAttributeValues": {":module": id, ":sk": version_id},
        "Limit": 1,
    })
}

pub fn get_provider_version_query(provider: &str, version: &str) -> Value {
    let id: String = format!("PROVIDER#{}", provider);
    let version_id = format!("VERSION#{}", zero_pad_semver(version, 3).unwrap());
    json!({
        "KeyConditionExpression": "PK = :provider AND SK = :sk",
        "ExpressionAttributeValues": {":provider": id, ":sk": version_id},
        "Limit": 1,
    })
}

pub fn get_stack_version_query(module: &str, track: &str, version: &str) -> Value {
    get_module_version_query(module, track, version)
}

pub fn get_all_deployments_query(
    project_id: &str,
    region: &str,
    environment: &str,
    include_deleted: bool,
) -> Value {
    if include_deleted {
        json!({
            "KeyConditionExpression": "begins_with(PK, :deployment_prefix)",
            "FilterExpression": "SK = :metadata",
            "ExpressionAttributeValues": {
                ":deployment_prefix": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, "",  environment)),
                ":metadata": "METADATA"
            }
        })
    } else {
        json!({
            "IndexName": "DeletedIndex",
            "KeyConditionExpression": "deleted_PK_base = :deleted_PK_base AND begins_with(PK, :deployment_prefix)",
            "ExpressionAttributeValues": {
                ":deleted_PK_base": format!("0|DEPLOYMENT#{}", get_deployment_identifier(project_id, region, "",  "")),
                ":deployment_prefix": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, "",  environment)),
            }
        })
    }
}

pub fn get_deployment_and_dependents_query(
    project_id: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
    include_deleted: bool,
) -> Value {
    if include_deleted {
        json!({
            "KeyConditionExpression": "PK = :pk",
            "ExpressionAttributeValues": {
                ":pk": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, deployment_id,  environment))
            }
        })
    } else {
        json!({
            "KeyConditionExpression": "PK = :pk",
            "FilterExpression": "deleted <> :deleted",
            "ExpressionAttributeValues": {
                ":pk": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, deployment_id,  environment)),
                ":deleted": 1
            }
        })
    }
}

pub fn get_deployment_query(
    project_id: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
    include_deleted: bool,
) -> Value {
    if include_deleted {
        json!({
            "KeyConditionExpression": "PK = :pk AND SK = :metadata",
            "ExpressionAttributeValues": {
                ":pk": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, deployment_id, environment)),
                ":metadata": "METADATA"
            }
        })
    } else {
        json!({
            "KeyConditionExpression": "PK = :pk AND SK = :metadata",
            "FilterExpression": "deleted = :deleted",
            "ExpressionAttributeValues": {
                ":pk": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, deployment_id, environment)),
                ":metadata": "METADATA",
                ":deleted": 0
            }
        })
    }
}

// TODO: use environment_refiner
pub fn get_deployments_using_module_query(
    project_id: &str,
    region: &str,
    module: &str,
    environment: &str,
    include_deleted: bool,
) -> Value {
    let _environment_refiner = if environment.is_empty() {
        ""
    } else if environment.contains('/') {
        &format!("{}::", environment)
    } else {
        &format!("{}/", environment)
    };

    if include_deleted {
        json!({
            "IndexName": "ModuleIndex",
            "KeyConditionExpression": "#module = :module AND begins_with(deleted_PK, :deployment_prefix)",
            "ExpressionAttributeNames": {
                "#module": "module_PK_base"  // Aliasing the reserved keyword
            },
            "ExpressionAttributeValues": {
                ":deployment_prefix": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, "",  environment)),
                ":module": format!("MODULE#{}#{}", get_deployment_identifier(project_id, region, "",  ""), module),
                ":metadata": "METADATA"
            },
            "FilterExpression": "SK = :metadata", // Accepted as it results are few (only possibly additionl depedencies)
        })
    } else {
        json!({
            "IndexName": "ModuleIndex",
            "KeyConditionExpression": "#module = :module AND begins_with(deleted_PK, :deployment_prefix)",
            "ExpressionAttributeNames": {
                "#module": "module_PK_base"  // Aliasing the reserved keyword
            },
            "ExpressionAttributeValues": {
                ":deployment_prefix": format!("0|DEPLOYMENT#{}", get_deployment_identifier(project_id, region, "",  environment)),
                ":module": format!("MODULE#{}#{}", get_deployment_identifier(project_id, region, "",  ""), module),
                ":metadata": "METADATA"
            },
            "FilterExpression": "SK = :metadata", // Accepted as it results are few (only possibly additionl depedencies)
        })
    }
}

/// Attributes a deployment list needs, and nothing else.
///
/// `GlobalModuleIndex` projects the whole item, and one query on it can span every
/// project in the organisation, so asking for the whole item would pull every
/// deployment's variables, output, policy_results, dependencies and tf_resources into a
/// single response. Those belong to the per-deployment endpoints. Narrowing the index
/// itself would be better still — it would cut the write cost of every deployment and
/// fit more rows in a 1MB page — but a projection cannot be altered once the index
/// exists, and this needs no migration.
///
/// A field added here has to exist in the index, which for a `projection_type = "ALL"`
/// index means any attribute of the item.
const GLOBAL_MODULE_LIST_ATTRIBUTES: &[&str] = &[
    "project_id",
    "region",
    "environment",
    "deployment_id",
    "module",
    "status",
    "epoch",
    "job_id",
    "module_version",
    "module_track",
    "module_type",
    "initiated_by",
    "has_drifted",
    "deleted",
    "reference",
    "error_text",
    "drift_detection",
    "next_drift_check_epoch",
];

/// The [`GLOBAL_MODULE_LIST_ATTRIBUTES`] as a `ProjectionExpression`, with an alias for
/// each one added to `names`.
///
/// Aliased without checking which of these are reserved keywords — several are
/// (module, region, status, reference, ...) and the list is long enough that aliasing
/// everything is less fragile than keeping track.
fn summary_projection(names: &mut serde_json::Map<String, Value>) -> String {
    GLOBAL_MODULE_LIST_ATTRIBUTES
        .iter()
        .map(|attr| {
            names.insert(format!("#{attr}"), json!(attr));
            format!("#{attr}")
        })
        .collect::<Vec<String>>()
        .join(", ")
}

/// Every deployment in a region, across all projects at once.
///
/// Reads `ReverseIndex`, which is partitioned by `SK`: every deployment's metadata row
/// has the same SK, so the whole fleet sits in one index partition and one query
/// answers for every module and every account.
///
/// Deleted deployments have no flag in these keys, so they are dropped by filter, which
/// means they are still read. Which projects the requester may see cannot be expressed
/// in the query, so the caller has to drop the rest from the result.
pub fn get_fleet_deployments_query(region: &str, include_deleted: bool) -> Value {
    let mut names = serde_json::Map::new();
    let projection = summary_projection(&mut names);

    let mut values = serde_json::Map::new();
    values.insert(":metadata".to_string(), json!("METADATA"));
    values.insert(":deployment_prefix".to_string(), json!("DEPLOYMENT#"));

    let mut filters = Vec::new();
    if !include_deleted {
        values.insert(":live".to_string(), json!(0));
        filters.push("#deleted = :live".to_string());
    }
    // Same belt and braces as the module query: the table is already per-region.
    if !region.is_empty() {
        values.insert(":region".to_string(), json!(region));
        filters.push("#region = :region".to_string());
    }

    let mut query = json!({
        "IndexName": "ReverseIndex",
        "KeyConditionExpression": "SK = :metadata AND begins_with(PK, :deployment_prefix)",
        "ProjectionExpression": projection,
        "ExpressionAttributeNames": Value::Object(names),
        "ExpressionAttributeValues": Value::Object(values),
    });
    if !filters.is_empty() {
        query["FilterExpression"] = json!(filters.join(" AND "));
    }
    query
}

/// Every deployment of a module, across all projects at once.
///
/// Reads `GlobalModuleIndex`, which is partitioned by the bare module name, so unlike
/// [`get_deployments_using_module_query`] it needs no project up front: one query
/// replaces a fan-out over every account. Which projects the requester may see cannot
/// be expressed in the query, so the caller has to drop the rest from the result.
///
/// Items are the summary in [`GLOBAL_MODULE_LIST_ATTRIBUTES`] rather than whole
/// deployments. DynamoDB narrows them only after reading, so this bounds the response,
/// not the read: a page still holds as many rows as it would otherwise.
pub fn get_global_deployments_using_module_query(
    module: &str,
    region: &str,
    include_deleted: bool,
) -> Value {
    let mut names = serde_json::Map::new();
    let projection = summary_projection(&mut names);

    let mut values = serde_json::Map::new();
    values.insert(":module".to_string(), json!(module));
    values.insert(":metadata".to_string(), json!("METADATA"));

    // Plans share the module attribute and so are indexed too; dependents are absent
    // altogether, having no deleted_PK to sort by.
    let mut filters = vec!["SK = :metadata".to_string()];

    // Belt and braces: the deployments table is already per-region, so this only
    // matters if a row is ever written to the wrong one. It has to be a filter because
    // the index keys hold no region to narrow on.
    if !region.is_empty() {
        values.insert(":region".to_string(), json!(region));
        filters.push("#region = :region".to_string());
    }

    let key_condition = if include_deleted {
        "#module = :module".to_string()
    } else {
        // deleted_PK is "<deleted flag>|<PK>", so the flag belongs to the prefix. Being
        // a key condition, this narrows the read instead of discarding rows afterwards,
        // and it excludes plans on the way.
        values.insert(":deployment_prefix".to_string(), json!("0|DEPLOYMENT#"));
        "#module = :module AND begins_with(deleted_PK, :deployment_prefix)".to_string()
    };

    json!({
        "IndexName": "GlobalModuleIndex",
        "KeyConditionExpression": key_condition,
        "FilterExpression": filters.join(" AND "),
        "ProjectionExpression": projection,
        "ExpressionAttributeNames": Value::Object(names),
        "ExpressionAttributeValues": Value::Object(values),
    })
}

pub fn get_plan_deployment_query(
    project_id: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
    job_id: &str,
) -> Value {
    json!({
        "KeyConditionExpression": "PK = :pk AND SK = :job_id",
        "FilterExpression": "deleted <> :deleted",
        "ExpressionAttributeValues": {
            ":pk": format!("PLAN#{}", get_deployment_identifier(project_id, region, deployment_id,  environment)),
            ":job_id": job_id,
            ":deleted": 1
        }
    })
}

pub fn get_deployment_history_plans_query(
    project_id: &str,
    region: &str,
    environment: Option<&str>,
) -> Value {
    // Use DeletedIndex to query plans by deleted_PK_base and PK prefix
    let deleted_pk_base = format!("0|PLAN#{}::{}", project_id, region);
    let pk_prefix = if let Some(env) = environment {
        format!(
            "PLAN#{}",
            get_deployment_identifier(project_id, region, "", env)
        )
    } else {
        format!("PLAN#{}::{}", project_id, region)
    };

    json!({
        "IndexName": "DeletedIndex",
        "KeyConditionExpression": "deleted_PK_base = :deleted_pk_base AND begins_with(PK, :pk_prefix)",
        "ExpressionAttributeValues": {
            ":deleted_pk_base": deleted_pk_base,
            ":pk_prefix": pk_prefix,
        },
    })
}

pub fn get_deployment_history_deleted_query(
    project_id: &str,
    region: &str,
    environment: Option<&str>,
) -> Value {
    // Use DeletedIndex with exact match on deleted_PK_base and begins_with on PK
    let deleted_pk_base = format!("1|DEPLOYMENT#{}::{}", project_id, region);

    let mut query = json!({
        "IndexName": "DeletedIndex",
        "KeyConditionExpression": "deleted_PK_base = :deleted_pk_base",
        "FilterExpression": "SK = :metadata",
        "ExpressionAttributeValues": {
            ":deleted_pk_base": deleted_pk_base,
            ":metadata": "METADATA",
        },
    });

    // If environment is specified, add it to FilterExpression
    if let Some(env) = environment {
        let pk_prefix = format!(
            "DEPLOYMENT#{}",
            get_deployment_identifier(project_id, region, "", env)
        );
        query["FilterExpression"] = json!("SK = :metadata AND begins_with(PK, :pk_prefix)");
        if let Some(values) = query
            .get_mut("ExpressionAttributeValues")
            .and_then(|v| v.as_object_mut())
        {
            values.insert(":pk_prefix".to_string(), json!(pk_prefix));
        }
    }

    query
}

pub fn get_dependents_query(
    project_id: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
) -> Value {
    json!({
        "KeyConditionExpression": "PK = :pk AND begins_with(SK, :dependent_prefix)",
        "FilterExpression": "deleted = :deleted",
        "ExpressionAttributeValues": {
            ":pk": format!("DEPLOYMENT#{}", get_deployment_identifier(project_id, region, deployment_id,  environment)),
            ":dependent_prefix": "DEPENDENT#",
            ":deleted": 0
        }
    })
}

pub fn get_deployments_to_driftcheck_query(project_id: &str, region: &str) -> Value {
    json!({
        "IndexName": "DriftCheckIndex",
        "KeyConditionExpression": "deleted_SK_base = :deleted_SK_base AND next_drift_check_epoch BETWEEN :start_epoch AND :current_epoch",
        "ExpressionAttributeValues": {
            ":deleted_SK_base": format!("0|METADATA#{}", get_deployment_identifier(project_id, region, "",  "")),
            ":start_epoch": 0,
            ":current_epoch": get_epoch()
        }
    })
}

pub fn get_all_projects_query() -> Value {
    // Only available using central role
    json!({
        "KeyConditionExpression": "PK = :PK",
        "ExpressionAttributeValues": {
            ":PK": "PROJECTS",
        }
    })
}

pub fn get_current_project_query(project_id: &str) -> Value {
    json!({
        "IndexName": "ReverseIndex",
        "KeyConditionExpression": "SK = :SK",
        "ExpressionAttributeValues": {
            ":SK": format!("PROJECT#{}", project_id),
        }
    })
}

// Event

pub fn get_events_query(
    project_id: &str,
    region: &str,
    deployment_id: &str,
    environment: &str,
    event_type: Option<&str>,
) -> Value {
    let mut query = json!({
        "KeyConditionExpression": "PK = :pk",
        "ExpressionAttributeValues": {":pk": format!("EVENT#{}", get_event_identifier(project_id, region, deployment_id, environment))},
        "ScanIndexForward": false
    });

    if let Some(etype) = event_type {
        if etype == "mutate" {
            query["FilterExpression"] = json!("#event = :apply OR #event = :destroy");
            query["ExpressionAttributeNames"] = json!({"#event": "event"});
            if let Some(values) = query
                .get_mut("ExpressionAttributeValues")
                .and_then(|v| v.as_object_mut())
            {
                values.insert(":apply".to_string(), json!("apply"));
                values.insert(":destroy".to_string(), json!("destroy"));
            }
        } else if etype == "plan" {
            query["FilterExpression"] = json!("#event = :plan");
            query["ExpressionAttributeNames"] = json!({"#event": "event"});
            if let Some(values) = query
                .get_mut("ExpressionAttributeValues")
                .and_then(|v| v.as_object_mut())
            {
                values.insert(":plan".to_string(), json!("plan"));
            }
        } else if !etype.is_empty() {
            query["FilterExpression"] = json!("#event = :event");
            query["ExpressionAttributeNames"] = json!({"#event": "event"});

            if let Some(values) = query
                .get_mut("ExpressionAttributeValues")
                .and_then(|v| v.as_object_mut())
            {
                values.insert(":event".to_string(), json!(etype));
            }
        }
    }

    query
}

pub fn get_all_events_between_query(region: &str, start_epoch: u128, end_epoch: u128) -> Value {
    json!({
        "IndexName": "RegionIndex",
        "KeyConditionExpression": "PK_base_region = :pk_base_region AND SK BETWEEN :start_epoch AND :end_epoch",
        "ExpressionAttributeValues": {
            ":pk_base_region": format!("EVENT#{}", region),
            ":start_epoch": start_epoch.to_string(),
            ":end_epoch": end_epoch.to_string(),
        },
        "ScanIndexForward": false,
    })
}

// Change record

pub fn get_change_records_for_deployment_query(
    project_id: &str,
    region: &str,
    environment: &str,
    deployment_id: &str,
    change_type: &str,
) -> Value {
    json!({
        "IndexName": "EpochIndex", // Sorted by epoch instead of job_id
        "KeyConditionExpression": "PK = :pk",
        "ExpressionAttributeValues": {
            ":pk": format!("{}#{}", change_type, get_change_record_identifier(project_id, region, deployment_id, environment)),
        },
        "ScanIndexForward": false,
    })
}

pub fn get_change_records_query(
    project_id: &str,
    region: &str,
    environment: &str,
    deployment_id: &str,
    job_id: &str,
    change_type: &str,
) -> Value {
    json!({
        "KeyConditionExpression": "PK = :pk AND SK = :sk",
        "ExpressionAttributeValues": {
            ":pk": format!("{}#{}", change_type, get_change_record_identifier(project_id, region, deployment_id, environment)),
            ":sk": job_id
        }
    })
}

// Policy

pub fn get_newest_policy_version_query(policy: &str, environment: &str) -> Value {
    json!({
        "KeyConditionExpression": "PK = :policy",
        "ExpressionAttributeValues": {":policy": format!("POLICY#{}", get_policy_identifier(policy, environment))},
        "ScanIndexForward": false,
        "Limit": 1,
    })
}

pub fn get_all_policies_query(environment: &str) -> Value {
    json!({
        "KeyConditionExpression": "PK = :current AND begins_with(SK, :policy_prefix)",
        "ExpressionAttributeValues": {":current": "CURRENT", ":policy_prefix": format!("POLICY#{}", environment)},
    })
}

pub fn get_policy_query(policy: &str, environment: &str, version: &str) -> Value {
    json!({
        "KeyConditionExpression": "PK = :policy AND SK = :version",
        "ExpressionAttributeValues": {
            ":policy": format!("POLICY#{}", get_policy_identifier(policy, environment)),
            ":version": format!("VERSION#{}", zero_pad_semver(version, 3).unwrap())
        },
        "Limit": 1,
    })
}

pub fn get_project_map_query() -> Value {
    json!({
        "KeyConditionExpression": "PK = :project_map",
        "ExpressionAttributeValues": {
            ":project_map": "project_map",
        },
        "Limit": 1,
    })
}

pub fn get_all_regions_query() -> Value {
    json!({
        "KeyConditionExpression": "PK = :all_regions",
        "ExpressionAttributeValues": {
            ":all_regions": "all_regions",
        },
        "Limit": 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Names used in an expression but left undefined, or defined and never used, are
    /// both rejected by DynamoDB at request time — the one class of mistake in these
    /// builders that no amount of local testing without an endpoint would otherwise
    /// catch.
    fn assert_expression_names_balance(query: &Value) {
        let defined = query["ExpressionAttributeNames"]
            .as_object()
            .expect("aliases")
            .keys()
            .cloned()
            .collect::<std::collections::HashSet<String>>();

        let expressions = [
            "KeyConditionExpression",
            "FilterExpression",
            "ProjectionExpression",
        ]
        .iter()
        .filter_map(|key| query.get(key).and_then(|v| v.as_str()))
        .collect::<Vec<&str>>()
        .join(" ");

        let used = expressions
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '#')
            .filter(|token| token.starts_with('#'))
            .map(String::from)
            .collect::<std::collections::HashSet<String>>();

        assert_eq!(used, defined, "in {expressions}");
    }

    #[test]
    fn global_module_query_asks_for_a_summary_not_whole_deployments() {
        let query = get_global_deployments_using_module_query("s3bucket", "us-west-2", false);
        let projection = query["ProjectionExpression"].as_str().unwrap();

        assert!(projection.contains("#module_version"));
        assert!(projection.contains("#project_id"));
        // The fields a list has no use for, and which make up most of a deployment.
        for fat in [
            "variables",
            "output",
            "policy_results",
            "dependencies",
            "tf_resources",
        ] {
            assert!(!projection.contains(fat), "{fat} should not be requested");
        }
        assert_expression_names_balance(&query);
    }

    #[test]
    fn fleet_query_reads_deployment_metadata_rows_as_summaries() {
        let query = get_fleet_deployments_query("us-west-2", false);

        assert_eq!(query["IndexName"], "ReverseIndex");
        // Plans share the table; their PK prefix keeps them out.
        assert!(query["KeyConditionExpression"]
            .as_str()
            .unwrap()
            .contains("begins_with(PK, :deployment_prefix)"));
        assert_eq!(
            query["ExpressionAttributeValues"][":deployment_prefix"],
            "DEPLOYMENT#"
        );
        let projection = query["ProjectionExpression"].as_str().unwrap();
        for fat in ["variables", "output", "policy_results", "tf_resources"] {
            assert!(!projection.contains(fat), "{fat} should not be requested");
        }
        assert!(query["FilterExpression"]
            .as_str()
            .unwrap()
            .contains("#deleted = :live"));
    }

    #[test]
    fn fleet_query_is_consistent_with_and_without_filters() {
        for region in ["us-west-2", ""] {
            for include_deleted in [true, false] {
                let query = get_fleet_deployments_query(region, include_deleted);
                assert_expression_names_balance(&query);
            }
        }
        // Nothing left to filter on, so no empty FilterExpression, which DynamoDB rejects.
        assert!(get_fleet_deployments_query("", true)
            .get("FilterExpression")
            .is_none());
    }

    /// Region is filtered on only when given, and its alias is shared with the
    /// projection, so both shapes have to stay consistent.
    #[test]
    fn global_module_query_is_consistent_with_and_without_a_region() {
        for region in ["us-west-2", ""] {
            for include_deleted in [true, false] {
                let query =
                    get_global_deployments_using_module_query("s3bucket", region, include_deleted);
                assert_expression_names_balance(&query);
            }
        }
    }
}
