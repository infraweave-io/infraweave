//! The on-disk token file (`~/.infraweave/tokens.json`) shared by the CLI
//! login commands and the HTTP client.

use crate::ci_auth::CiSource;
use crate::oidc::PublicClient;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// How the stored tokens were obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMethod {
    /// Browser-based OAuth login (`infraweave login`). Has a refresh token.
    Interactive,
    /// CI OIDC token exchange (`infraweave login --ci`). No refresh token;
    /// renewed by re-running the recorded [`CiSource`].
    Ci,
}

/// Contents of the tokens file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredTokens {
    pub access_token: String,
    /// For CI logins this holds the same value as `access_token`, so readers
    /// that only know about `id_token` keep working.
    pub id_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
    pub api_endpoint: String,
    #[serde(default)]
    pub region: Option<String>,
    /// Missing in files written before CI login existed; treated as interactive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<AuthMethod>,
    /// Where the CI OIDC token came from, so it can be fetched again on expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci_source: Option<CiSource>,
    /// The IdP client an interactive login signed in with directly; refreshes
    /// go to its token endpoint. Missing for logins through the IAM-protected
    /// token bridge, which refresh through the bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_client: Option<PublicClient>,
}

impl StoredTokens {
    pub fn auth_method(&self) -> AuthMethod {
        self.method.unwrap_or(AuthMethod::Interactive)
    }

    /// The token to send as `Authorization: Bearer` on API calls.
    ///
    /// Interactive logins send the access token once it carries an
    /// `iw/` scope (the API's `OIDC_SCOPES` asks for them), and the ID
    /// token otherwise. This is only a client-side choice; the server verifies
    /// whichever token it gets. CI logins always send the access token.
    pub fn bearer_token(&self) -> &str {
        match self.auth_method() {
            AuthMethod::Interactive if has_iw_scope(&self.access_token) => &self.access_token,
            AuthMethod::Interactive => &self.id_token,
            AuthMethod::Ci => &self.access_token,
        }
    }
}

/// Load tokens from the default tokens file, on the blocking thread pool.
pub async fn load_tokens() -> Result<StoredTokens> {
    tokio::task::spawn_blocking(load_default_tokens)
        .await
        .context("Loading the tokens file failed")?
}

fn load_default_tokens() -> Result<StoredTokens> {
    let path = env_utils::config_path::get_token_path()?;
    if !path.exists() {
        return Err(anyhow!(
            "Tokens file not found at {}. Please run 'infraweave login' first.",
            path.display()
        ));
    }
    load_tokens_from(&path)
}

pub fn load_tokens_from(path: &Path) -> Result<StoredTokens> {
    let json = std::fs::read_to_string(path)
        .context("Failed to read tokens file. Please run 'infraweave login' to re-authenticate.")?;
    serde_json::from_str(&json)
        .context("Failed to parse tokens file. Please run 'infraweave login' to re-authenticate.")
}

/// Write tokens to the default tokens file with owner-only permissions.
pub fn store_tokens(tokens: &StoredTokens) -> Result<()> {
    let path = env_utils::config_path::get_token_path()?;
    store_tokens_at(&path, tokens)
}

pub fn store_tokens_at(path: &Path, tokens: &StoredTokens) -> Result<()> {
    write_owner_only(path, &serde_json::to_string_pretty(tokens)?)
}

/// Drop the stored tokens but keep the API endpoint, so the CLI stays in HTTP
/// mode (and asks for a login) instead of falling back to direct cloud access.
pub fn clear_tokens_at(path: &Path, api_endpoint: &str) -> Result<()> {
    write_owner_only(
        path,
        &serde_json::to_string_pretty(&serde_json::json!({ "api_endpoint": api_endpoint }))?,
    )
}

fn write_owner_only(path: &Path, json: &str) -> Result<()> {
    use std::io::Write;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    // Create the file as 0600 so it is never readable by others, even briefly.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .context("Failed to write tokens to file")?;
    file.write_all(json.as_bytes())
        .context("Failed to write tokens to file")?;

    // `mode` only applies on creation; tighten files written by older versions.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .context("Failed to set token file permissions")?;
    }

    // TODO: On Windows, consider restricting ACLs to the current user.
    Ok(())
}

/// Scope prefix of the InfraWeave resource server's custom scopes.
pub const IW_SCOPE_PREFIX: &str = "iw/";

/// Decode a JWT payload without verifying it. Only for local decisions
/// (expiry, which token to send); the server validates the signature.
fn decode_jwt_payload(token: &str) -> Result<serde_json::Value> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(anyhow!("Invalid JWT format"));
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(parts[1])
        .context("Failed to decode JWT payload")?;
    serde_json::from_str(
        &String::from_utf8(payload_bytes).context("JWT payload is not valid UTF-8")?,
    )
    .context("Failed to parse JWT payload JSON")
}

/// Whether the token's space-separated `scope` claim contains at least one
/// `iw/` scope. Malformed tokens and tokens without `scope` give false.
pub fn has_iw_scope(token: &str) -> bool {
    decode_jwt_payload(token)
        .ok()
        .and_then(|payload| payload.get("scope")?.as_str().map(str::to_owned))
        .is_some_and(|scope| {
            scope
                .split_whitespace()
                .any(|s| s.starts_with(IW_SCOPE_PREFIX))
        })
}

/// Read the `exp` claim from a JWT without verifying it. Only used for local
/// expiry checks; the server validates the signature on every call.
pub fn extract_jwt_expiration(token: &str) -> Result<i64> {
    decode_jwt_payload(token)?
        .get("exp")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| anyhow!("No exp field in JWT"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ci_auth::CiTokenSource;
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

    pub(crate) fn make_jwt(payload_json: &str) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(payload_json);
        let signature = URL_SAFE_NO_PAD.encode(b"fakesig");
        format!("{}.{}.{}", header, payload, signature)
    }

    #[test]
    fn old_token_file_without_method_is_interactive() {
        let json = r#"{
            "access_token": "acc",
            "id_token": "idt",
            "refresh_token": "ref",
            "expires_at": 1700000000,
            "api_endpoint": "https://api.example.com",
            "region": "us-west-2"
        }"#;
        let tokens: StoredTokens = serde_json::from_str(json).unwrap();
        assert!(tokens.method.is_none());
        assert!(tokens.ci_source.is_none());
        assert_eq!(tokens.auth_method(), AuthMethod::Interactive);
        assert_eq!(tokens.bearer_token(), "idt");
    }

    #[test]
    fn minimal_token_file_parses() {
        let json = r#"{"access_token":"a","id_token":"i","api_endpoint":"http://localhost"}"#;
        let tokens: StoredTokens = serde_json::from_str(json).unwrap();
        assert!(tokens.refresh_token.is_none());
        assert!(tokens.expires_at.is_none());
        assert!(tokens.region.is_none());
    }

    #[test]
    fn ci_tokens_round_trip_and_use_access_token_as_bearer() {
        let tokens = StoredTokens {
            access_token: "m2m".into(),
            id_token: "m2m".into(),
            refresh_token: None,
            expires_at: Some(1700000000),
            api_endpoint: "https://api.example.com".into(),
            region: None,
            method: Some(AuthMethod::Ci),
            ci_source: Some(CiSource {
                source: CiTokenSource::GithubActions {
                    audience: "infraweave".into(),
                },
                scope: Some("publish".into()),
            }),
            oidc_client: None,
        };
        let json = serde_json::to_value(&tokens).unwrap();
        assert_eq!(json["method"], "ci");
        assert_eq!(json["ci_source"]["type"], "github_actions");
        assert_eq!(json["ci_source"]["audience"], "infraweave");
        assert_eq!(json["ci_source"]["scope"], "publish");

        let back: StoredTokens = serde_json::from_value(json).unwrap();
        assert_eq!(back.auth_method(), AuthMethod::Ci);
        assert_eq!(back.ci_source, tokens.ci_source);
        assert_eq!(back.bearer_token(), "m2m");
    }

    #[test]
    fn store_tokens_round_trip_with_owner_only_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        let tokens = StoredTokens {
            access_token: "acc".into(),
            id_token: "idt".into(),
            refresh_token: Some("ref".into()),
            expires_at: Some(9999999999),
            api_endpoint: "http://localhost:9090".into(),
            region: Some("us-west-2".into()),
            method: Some(AuthMethod::Interactive),
            ci_source: None,
            oidc_client: None,
        };
        store_tokens_at(&path, &tokens).unwrap();
        // Overwrite to exercise the truncate path.
        store_tokens_at(&path, &tokens).unwrap();

        let loaded = load_tokens_from(&path).unwrap();
        assert_eq!(loaded.access_token, "acc");
        assert_eq!(loaded.refresh_token.as_deref(), Some("ref"));
        assert_eq!(loaded.region.as_deref(), Some("us-west-2"));
        assert_eq!(loaded.auth_method(), AuthMethod::Interactive);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    fn interactive_tokens(access_token: &str, id_token: &str) -> StoredTokens {
        StoredTokens {
            access_token: access_token.into(),
            id_token: id_token.into(),
            refresh_token: Some("ref".into()),
            expires_at: None,
            api_endpoint: "https://api.example.com".into(),
            region: None,
            method: Some(AuthMethod::Interactive),
            ci_source: None,
            oidc_client: None,
        }
    }

    #[test]
    fn interactive_bearer_is_access_token_with_iw_scope() {
        let access = make_jwt(r#"{"token_use":"access","scope":"openid email iw/read iw/apply"}"#);
        let tokens = interactive_tokens(&access, "idt");
        assert!(has_iw_scope(&access));
        assert_eq!(tokens.bearer_token(), access);
    }

    #[test]
    fn interactive_bearer_is_id_token_without_iw_scope() {
        // Today's Cognito access token: only OIDC scopes.
        let access = make_jwt(r#"{"token_use":"access","scope":"openid email profile"}"#);
        assert_eq!(interactive_tokens(&access, "idt").bearer_token(), "idt");

        // No scope claim at all, a non-string scope, and a look-alike prefix.
        for payload in [
            r#"{"token_use":"access"}"#,
            r#"{"scope":["iw/read"]}"#,
            r#"{"scope":"other/iw/read"}"#,
        ] {
            let access = make_jwt(payload);
            assert!(!has_iw_scope(&access), "{payload}");
            assert_eq!(interactive_tokens(&access, "idt").bearer_token(), "idt");
        }
    }

    #[test]
    fn interactive_bearer_falls_back_to_id_token_for_malformed_access_token() {
        for access in [
            "not-a-jwt",
            "",
            "a.b",
            "header.!!!notbase64!!!.sig",
            crate::client::LOCAL_TOKEN,
        ] {
            assert!(!has_iw_scope(access), "{access}");
            assert_eq!(interactive_tokens(access, "idt").bearer_token(), "idt");
        }
        // Valid base64 but not JSON.
        let not_json = format!("h.{}.s", URL_SAFE_NO_PAD.encode("scope=iw/read"));
        assert_eq!(interactive_tokens(&not_json, "idt").bearer_token(), "idt");
    }

    #[test]
    fn ci_bearer_is_access_token_regardless_of_scope() {
        let access = make_jwt(r#"{"scope":"openid"}"#);
        let mut tokens = interactive_tokens(&access, "other");
        tokens.method = Some(AuthMethod::Ci);
        assert_eq!(tokens.bearer_token(), access);
    }

    #[test]
    fn extract_jwt_expiration_cases() {
        assert_eq!(
            extract_jwt_expiration(&make_jwt(r#"{"exp":1700000000}"#)).unwrap(),
            1700000000
        );
        assert!(extract_jwt_expiration(&make_jwt(r#"{"sub":"x"}"#))
            .unwrap_err()
            .to_string()
            .contains("No exp field"));
        assert!(extract_jwt_expiration("onlytwoparts.here").is_err());
        assert!(extract_jwt_expiration("").is_err());
    }
}
