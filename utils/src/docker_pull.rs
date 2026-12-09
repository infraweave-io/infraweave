//! Image pulls through bollard with the user's `docker login` credentials.
//!
//! The Docker daemon does not read `~/.docker/config.json`; the CLI reads it
//! and sends the credentials along with the pull. Bollard does not, so without
//! this every pull is anonymous and private registries answer 401.

use anyhow::{anyhow, Result};
use bollard::auth::DockerCredentials;
use bollard::query_parameters::CreateImageOptionsBuilder;
use bollard::Docker;
use futures_util::StreamExt;

/// Key Docker uses for Docker Hub in its config and credential helpers.
const DOCKER_HUB_SERVER: &str = "https://index.docker.io/v1/";

/// Returns the registry part of an image reference, using the same rule as
/// the docker CLI: the first path segment is a registry only if it looks like
/// a host (has a `.` or `:`, or is `localhost`).
fn registry_host(image: &str) -> &str {
    match image.split_once('/') {
        Some((first, _)) if first.contains('.') || first.contains(':') || first == "localhost" => {
            first
        }
        _ => DOCKER_HUB_SERVER,
    }
}

/// Looks up credentials for the image's registry in the docker config
/// (`$DOCKER_CONFIG` or `~/.docker/config.json`, including credential
/// helpers). Returns `None` if there are none, giving an anonymous pull.
pub async fn registry_credentials(image: &str) -> Option<DockerCredentials> {
    let server = registry_host(image).to_string();
    let lookup_server = server.clone();
    // docker_credential reads files and may run a credential helper.
    let credential =
        tokio::task::spawn_blocking(move || docker_credential::get_credential(&lookup_server))
            .await
            .ok()?
            .ok()?;

    Some(match credential {
        docker_credential::DockerCredential::IdentityToken(token) => DockerCredentials {
            identitytoken: Some(token),
            serveraddress: Some(server),
            ..Default::default()
        },
        docker_credential::DockerCredential::UsernamePassword(username, password) => {
            DockerCredentials {
                username: Some(username),
                password: Some(password),
                serveraddress: Some(server),
                ..Default::default()
            }
        }
    })
}

/// Pulls `image`, authenticating with the docker config credentials for its
/// registry when there are any. `platform` is e.g. `linux/amd64`.
pub async fn pull_image(docker: &Docker, image: &str, platform: Option<&str>) -> Result<()> {
    let mut options = CreateImageOptionsBuilder::default().from_image(image);
    if let Some(platform) = platform {
        options = options.platform(platform);
    }
    let credentials = registry_credentials(image).await;

    let mut pull_stream = docker.create_image(Some(options.build()), None, credentials);
    while let Some(pull_result) = pull_stream.next().await {
        pull_result.map_err(|e| anyhow!("Failed to pull image {}: {}", image, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_host_of_registry_image() {
        assert_eq!(registry_host("ghcr.io/owner/repo/opentofu:1"), "ghcr.io");
        assert_eq!(
            registry_host("mcr.microsoft.com/azure-functions/python:4"),
            "mcr.microsoft.com"
        );
    }

    #[test]
    fn registry_host_of_docker_hub_image() {
        assert_eq!(registry_host("alpine:3.20"), DOCKER_HUB_SERVER);
        assert_eq!(registry_host("floci/floci:2.5.0"), DOCKER_HUB_SERVER);
    }

    #[test]
    fn registry_host_of_local_registry() {
        assert_eq!(registry_host("localhost:5000/x:1"), "localhost:5000");
        assert_eq!(registry_host("localhost/x:1"), "localhost");
    }
}
