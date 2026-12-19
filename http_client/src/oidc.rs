//! Direct calls to the identity provider for interactive logins, using the
//! public client the API advertises on `/api/v1/meta` (`oidc`). Needs no
//! cloud credentials: the same flow the web frontend uses (code + PKCE).

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};

/// The IdP's public client, as advertised by the API's `/api/v1/meta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicClient {
    pub client_id: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    /// RFC 7009 token revocation, used by `infraweave logout`. Missing from
    /// APIs (and token files) that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_endpoint: Option<String>,
}

/// The tokens an OAuth token endpoint returns.
#[derive(Debug, Deserialize)]
pub struct OidcTokens {
    pub access_token: Option<String>,
    pub id_token: Option<String>,
    pub refresh_token: Option<String>,
}

/// POST a grant to the client's token endpoint.
pub async fn token_request(client: &PublicClient, params: &[(&str, &str)]) -> Result<OidcTokens> {
    let mut form = vec![("client_id", client.client_id.as_str())];
    form.extend_from_slice(params);

    let response = reqwest::Client::builder()
        .user_agent(env_utils::http_user_agent())
        .build()?
        .post(&client.token_endpoint)
        .form(&form)
        .send()
        .await
        .with_context(|| format!("Failed to call token endpoint {}", client.token_endpoint))?;

    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "Token endpoint returned status {}: {}",
            status.as_u16(),
            body
        ));
    }
    serde_json::from_str(&body).context("Failed to parse token endpoint response")
}

/// Revoke a refresh token at the client's revocation endpoint (RFC 7009).
pub async fn revoke_refresh_token(client: &PublicClient, refresh_token: &str) -> Result<()> {
    let endpoint = client
        .revocation_endpoint
        .as_deref()
        .ok_or_else(|| anyhow!("The identity provider advertises no revocation endpoint"))?;
    let response = reqwest::Client::builder()
        .user_agent(env_utils::http_user_agent())
        .timeout(std::time::Duration::from_secs(10))
        .build()?
        .post(endpoint)
        .form(&[
            ("client_id", client.client_id.as_str()),
            ("token", refresh_token),
            ("token_type_hint", "refresh_token"),
        ])
        .send()
        .await
        .with_context(|| format!("Failed to call revocation endpoint {}", endpoint))?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(anyhow!(
            "Revocation endpoint returned status {}: {}",
            status.as_u16(),
            body
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci_auth::tests::one_shot_server;

    #[tokio::test]
    async fn token_request_posts_form_with_client_id() {
        let (base, handle) = one_shot_server(
            200,
            r#"{"access_token":"a","id_token":"i","token_type":"Bearer","expires_in":3600}"#,
        );
        let client = PublicClient {
            client_id: "abc123".into(),
            authorization_endpoint: format!("{}/oauth2/authorize", base),
            token_endpoint: format!("{}/oauth2/token", base),
            revocation_endpoint: None,
        };
        let tokens = token_request(
            &client,
            &[("grant_type", "refresh_token"), ("refresh_token", "r/t")],
        )
        .await
        .unwrap();
        assert_eq!(tokens.access_token.as_deref(), Some("a"));
        assert_eq!(tokens.id_token.as_deref(), Some("i"));
        assert!(tokens.refresh_token.is_none());

        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /oauth2/token HTTP/1.1"));
        assert!(!request.to_ascii_lowercase().contains("authorization:"));
        let body = &request[request.find("\r\n\r\n").unwrap() + 4..];
        assert_eq!(
            body,
            "client_id=abc123&grant_type=refresh_token&refresh_token=r%2Ft"
        );
    }

    #[tokio::test]
    async fn token_request_reports_idp_errors() {
        let (base, handle) = one_shot_server(400, r#"{"error":"invalid_grant"}"#);
        let client = PublicClient {
            client_id: "abc123".into(),
            authorization_endpoint: String::new(),
            token_endpoint: format!("{}/oauth2/token", base),
            revocation_endpoint: None,
        };
        let err = token_request(&client, &[("grant_type", "refresh_token")])
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("400") && err.contains("invalid_grant"),
            "{}",
            err
        );
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn revoke_posts_the_refresh_token() {
        let (base, handle) = one_shot_server(200, "");
        let client = PublicClient {
            client_id: "abc123".into(),
            authorization_endpoint: String::new(),
            token_endpoint: String::new(),
            revocation_endpoint: Some(format!("{}/oauth2/revoke", base)),
        };
        revoke_refresh_token(&client, "r/t").await.unwrap();
        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /oauth2/revoke HTTP/1.1"));
        let body = &request[request.find("\r\n\r\n").unwrap() + 4..];
        assert_eq!(
            body,
            "client_id=abc123&token=r%2Ft&token_type_hint=refresh_token"
        );
    }
}
