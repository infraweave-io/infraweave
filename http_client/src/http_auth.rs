use anyhow::{anyhow, Result};
use serde_json::Value;

/// The error for a cloud provider whose feature this build left out (a fork can
/// build only some clouds; see `.github/CI.md`).
pub fn cloud_not_compiled(provider: &str) -> anyhow::Error {
    anyhow!(
        "cloud provider '{provider}' is not compiled into this binary; build it with the `{provider}` feature"
    )
}

/// Returns (has_credentials, default_region) for the current cloud environment.
///
/// Dispatches to the appropriate cloud provider based on the `CLOUD_PROVIDER`
/// environment variable. Useful for CLI login flows that need to check credential
/// availability before attempting authenticated requests.
pub async fn get_auth_context() -> Result<(bool, String)> {
    let provider = std::env::var("CLOUD_PROVIDER")
        .unwrap_or_else(|_| "aws".to_string())
        .to_lowercase();

    match provider.as_str() {
        #[cfg(feature = "aws")]
        "aws" => env_aws_direct::get_aws_auth_context().await,
        #[cfg(not(feature = "aws"))]
        "aws" => Err(cloud_not_compiled("aws")),
        "azure" => {
            // TODO: Implement Azure auth context
            Err(anyhow!(
                "Azure auth context not yet implemented. Use AWS or set CLOUD_PROVIDER=none."
            ))
        }
        "none" => Ok((false, String::new())),
        _ => Err(anyhow!("Unsupported cloud provider: {}", provider)),
    }
}

/// Makes an authenticated HTTP call, returning the raw status code and body text.
///
/// Unlike `call_authenticated_http`, this does NOT check the status or parse JSON,
/// giving the caller full control over response handling. Supports an optional
/// region override for cases where the region is discovered at runtime (e.g. CLI login).
///
/// Dispatches to the appropriate cloud provider based on the `CLOUD_PROVIDER`
/// environment variable (defaults to "aws").
pub async fn call_authenticated_http_raw(
    method: &str,
    url: &str,
    body: Option<Value>,
    region_override: Option<&str>,
) -> Result<(u16, String)> {
    let provider = std::env::var("CLOUD_PROVIDER")
        .unwrap_or_else(|_| "aws".to_string())
        .to_lowercase();

    match provider.as_str() {
        #[cfg(feature = "aws")]
        "aws" => {
            env_aws_direct::call_authenticated_http_raw(method, url, body, region_override).await
        }
        #[cfg(not(feature = "aws"))]
        "aws" => {
            let _ = region_override;
            Err(cloud_not_compiled("aws"))
        }
        "azure" => {
            // TODO: Implement Azure raw authenticated HTTP
            Err(anyhow!("Azure raw authenticated HTTP not yet implemented."))
        }
        "none" => call_unauthenticated_http_raw(method, url, body).await,
        _ => Err(anyhow!("Unsupported cloud provider: {}", provider)),
    }
}

/// Makes an authenticated HTTP call to the internal API using the appropriate cloud provider authentication
///
/// This function automatically detects the cloud provider from the environment and uses
/// the appropriate authentication mechanism:
/// - AWS: SigV4 signing for API Gateway
/// - Azure: Azure AD token authentication
///
/// # Arguments
/// * `method` - HTTP method (GET, POST, PUT, DELETE)
/// * `url` - Full URL to the API endpoint
/// * `body` - Optional JSON body for the request
///
/// # Returns
/// The JSON response from the API
///
/// # Environment Variables
/// - `CLOUD_PROVIDER` - The cloud provider to use (aws, azure, or none)
///
/// # Examples
/// ```no_run
/// use http_client::http_auth::call_authenticated_http;
/// use serde_json::json;
///
/// #[tokio::main]
/// async fn main() -> anyhow::Result<()> {
///     let result = call_authenticated_http(
///         "PUT",
///         "https://api.example.com/api/v1/module/dev/my-module/1.0.0/deprecate",
///         Some(json!({"message": "Deprecated due to security issue"})),
///     ).await?;
///     println!("Result: {:?}", result);
///     Ok(())
/// }
/// ```
pub async fn call_authenticated_http(
    method: &str,
    url: &str,
    body: Option<Value>,
) -> Result<Value> {
    let provider = std::env::var("CLOUD_PROVIDER")
        .unwrap_or_else(|_| "aws".to_string())
        .to_lowercase();

    match provider.as_str() {
        #[cfg(feature = "aws")]
        "aws" => env_aws_direct::call_authenticated_http(method, url, body).await,
        #[cfg(not(feature = "aws"))]
        "aws" => Err(cloud_not_compiled("aws")),
        #[cfg(feature = "azure")]
        "azure" => env_azure_direct::call_authenticated_http(method, url, body).await,
        #[cfg(not(feature = "azure"))]
        "azure" => Err(cloud_not_compiled("azure")),
        "none" => {
            // For local development or testing without authentication
            call_unauthenticated_http(method, url, body).await
        }
        _ => Err(anyhow!("Unsupported cloud provider: {}", provider)),
    }
}

/// Makes an unauthenticated HTTP call (for local development)
///
/// # Arguments
/// * `method` - HTTP method (GET, POST, PUT, DELETE)
/// * `url` - Full URL to the API endpoint
/// * `body` - Optional JSON body for the request
///
/// # Returns
/// The JSON response from the API
pub async fn call_unauthenticated_http(
    method: &str,
    url: &str,
    body: Option<Value>,
) -> Result<Value> {
    let client = reqwest::Client::builder()
        .user_agent(env_utils::http_user_agent())
        .build()?;
    let mut request = match method.to_uppercase().as_str() {
        "GET" => client.get(url),
        "POST" => client.post(url),
        "PUT" => client.put(url),
        "DELETE" => client.delete(url),
        _ => return Err(anyhow!("Unsupported HTTP method: {}", method)),
    };

    if let Some(json_body) = body {
        request = request.json(&json_body);
    }

    let response = request
        .send()
        .await
        .map_err(|e| anyhow!("Failed to send request: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let error_text = response
            .text()
            .await
            .unwrap_or_else(|_| "Unknown error".to_string());
        return Err(anyhow!("API returned error {}: {}", status, error_text));
    }

    // Parse the JSON response
    let result: Value = response
        .json()
        .await
        .map_err(|e| anyhow!("Failed to parse response: {}", e))?;

    Ok(result)
}

/// Makes an unauthenticated HTTP call, returning raw status code and body text.
async fn call_unauthenticated_http_raw(
    method: &str,
    url: &str,
    body: Option<Value>,
) -> Result<(u16, String)> {
    let client = reqwest::Client::builder()
        .user_agent(env_utils::http_user_agent())
        .build()?;
    let mut request = match method.to_uppercase().as_str() {
        "GET" => client.get(url),
        "POST" => client.post(url),
        "PUT" => client.put(url),
        "DELETE" => client.delete(url),
        _ => return Err(anyhow!("Unsupported HTTP method: {}", method)),
    };

    if let Some(json_body) = body {
        request = request.json(&json_body);
    }

    let response = request
        .send()
        .await
        .map_err(|e| anyhow!("Failed to send request: {}", e))?;

    let status = response.status().as_u16();
    let body_text = response
        .text()
        .await
        .map_err(|e| anyhow!("Failed to read response body: {}", e))?;

    Ok((status, body_text))
}
