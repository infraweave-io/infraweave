//! The caller's scopes per project (`GET /api/v1/auth/access`).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::client::http_get;

/// `GET /api/v1/auth/access`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerAccess {
    #[serde(default)]
    pub username: String,
    /// `human` or `ci`.
    #[serde(default)]
    pub caller: String,
    /// `claim` or `entitlements`.
    #[serde(default)]
    pub project_access: String,
    /// Every scope in the token, `openid` and friends included.
    #[serde(default)]
    pub token_scopes: Vec<String>,
    /// The token's projects (its allowed-projects claim).
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectScopes>,
    #[serde(default)]
    pub entitlements_updated_at: Option<i64>,
    #[serde(default)]
    pub entitlements_expires_at: Option<i64>,
}

/// What the caller may do in one project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectScopes {
    /// Allowed in the project and carried by the token: usable now.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// Allowed in the project but not in the token: needs a login that asks
    /// for them.
    #[serde(default)]
    pub not_in_token: Vec<String>,
}

/// The caller's identity and usable scopes per project.
pub async fn http_get_auth_access() -> Result<CallerAccess> {
    let value = http_get("/api/v1/auth/access").await?;
    serde_json::from_value(value).context("Failed to parse /api/v1/auth/access response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_access_parses_contract_example() {
        let access: CallerAccess = serde_json::from_str(
            r#"{
              "username": "IDP_alice@example.com",
              "caller": "human",
              "project_access": "entitlements",
              "token_scopes": ["iw/plan", "iw/read", "openid"],
              "projects": {
                "222222222222": {
                  "scopes": ["iw/plan", "iw/read"],
                  "not_in_token": ["iw/apply", "iw/destroy", "iw/reapply"]
                },
                "111111111111": { "scopes": ["iw/read"], "not_in_token": [] }
              },
              "entitlements_updated_at": 1795180005,
              "entitlements_expires_at": 1795270005
            }"#,
        )
        .unwrap();
        assert_eq!(access.caller, "human");
        assert_eq!(
            access.projects["222222222222"].scopes,
            ["iw/plan", "iw/read"]
        );
        assert_eq!(access.projects["222222222222"].not_in_token.len(), 3);
        assert!(access.projects["111111111111"].not_in_token.is_empty());
        assert_eq!(access.entitlements_expires_at, Some(1795270005));
    }

    #[test]
    fn auth_access_parses_ci_and_claim_mode_shapes() {
        let access: CallerAccess = serde_json::from_str(
            r#"{"username":"github:org/x","caller":"ci","project_access":"claim",
                "token_scopes":["iw/plan","iw/read"],
                "projects":{"333333333333":{"scopes":["iw/plan","iw/read"],
                  "not_in_token":["iw/apply","iw/destroy","iw/reapply"]}},
                "entitlements_updated_at":null,"entitlements_expires_at":null}"#,
        )
        .unwrap();
        assert_eq!(access.projects["333333333333"].scopes.len(), 2);
        assert_eq!(access.entitlements_updated_at, None);
        assert_eq!(access.entitlements_expires_at, None);
    }
}
