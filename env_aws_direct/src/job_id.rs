use serde::Deserialize;

#[derive(Debug, Deserialize)]
struct TaskMetadata {
    #[serde(rename = "TaskARN")]
    task_arn: String,
}

use reqwest::Client;
use std::env;

const METADATA_ATTEMPTS: u32 = 10;

pub async fn get_current_job_id() -> Result<String, anyhow::Error> {
    if !env_utils::runtime_env::is_running_in_ecs() && env_utils::runtime_env::has_local_dynamodb()
    {
        return Ok("running-test-job-id".to_string());
    };

    let metadata_uri = env::var("ECS_CONTAINER_METADATA_URI_V4")
        .or_else(|_| env::var("ECS_CONTAINER_METADATA_URI"))
        .expect("ECS metadata URI not found in environment variables");

    let task_metadata_url = format!("{}/task", metadata_uri);

    // The metadata endpoint can lag the container start by a moment (floci's
    // emulated ECS answers 404 for its first second), so retry briefly.
    let client = Client::new();
    let mut attempt = 1;
    let response = loop {
        let response = client.get(&task_metadata_url).send().await?;
        if response.status().is_success() {
            break response;
        }
        if attempt >= METADATA_ATTEMPTS {
            anyhow::bail!(
                "Failed to get task metadata after {} attempts: HTTP {}",
                attempt,
                response.status()
            );
        }
        attempt += 1;
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };

    let task_metadata: TaskMetadata = response.json().await?;
    let task_arn = task_metadata.task_arn;

    eprintln!("Task ARN: {}", task_arn);

    let job_id = task_arn.split('/').next_back().unwrap().to_string();

    Ok(job_id)
}
