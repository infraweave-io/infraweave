use anyhow::{anyhow, Result};
use bollard::Docker;
use std::env;

pub async fn check_for_container_runtime() -> Result<()> {
    let docker_host_env = env::var_os("DOCKER_HOST");
    if let Ok(client) = Docker::connect_with_local_defaults() {
        match client.version().await {
            Ok(_) => Ok(()),
            Err(e) => Err(anyhow!(
                "Container runtime is NOT available or reachable: {}",
                e
            )),
        }
    } else {
        if docker_host_env.is_none() {
            Err(anyhow!("Failed to initialize local container client, engine might not be running or DOCKER_HOST has not been set"))
        } else {
            Err(anyhow!(
                "Failed to initialize local container client, engine might not be running"
            ))
        }
    }
}
