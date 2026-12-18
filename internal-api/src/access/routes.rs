//! `GET /api/v1/auth/access`: which scopes the caller can use in each project.
//!
//! A JWT route: the gateway authenticates, and the handler reads the caller
//! only from the verified claims header.
//!
//! The projects are the token's allowed-projects claim, since every request is
//! checked against it. Per project, the allowed scopes are:
//!
//! * people in claim mode: every project scope (the claim grants every
//!   action);
//! * people in entitlements mode, and CI tokens in every mode:
//!   `iw/read` (reads need only the claim) plus what the access
//!   authz gives in that account.
//!
//! `scopes` is the part of that the token carries, i.e. what this caller can
//! do right now; `not_in_token` is what it could do after signing in with
//! more scopes.

use axum::{
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

use super::{
    claim_projects, evaluate, identify_caller, AccessContext, AccessError, Caller,
    ProjectAccessMode,
};
use crate::http_authz::extract_verified_claims;
use crate::route_scopes::{token_scopes, PROJECT_SCOPES, SCOPE_READ};

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/auth/access",
    tag = "auth",
    responses(
        (status = 200, description = "The caller and the scopes it can use per project"),
        (status = 401, description = "No verified claims"),
        (status = 403, description = "No username in token"),
        (status = 503, description = "temporarily_unavailable: access table or authz error")
    )
))]
pub(crate) async fn handle_access(headers: HeaderMap) -> Response {
    match access(&headers).await {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err(e) => e.rejection().into_response(),
    }
}

/// One project's entry: the allowed scopes split by whether the token has them.
fn project_entry(allowed: &BTreeSet<String>, token: &BTreeSet<String>) -> Value {
    let (scopes, not_in_token): (Vec<&String>, Vec<&String>) =
        allowed.iter().partition(|s| token.contains(*s));
    json!({ "scopes": scopes, "not_in_token": not_in_token })
}

/// The projects' allowed scopes, by account.
type AllowedIn = Box<dyn Fn(&str) -> BTreeSet<String>>;

/// Who is asking, as reported back.
struct Who {
    username: String,
    caller: &'static str,
    mode: ProjectAccessMode,
    entitlements_updated_at: Option<i64>,
    entitlements_expires_at: Option<i64>,
}

pub(crate) async fn access(headers: &HeaderMap) -> Result<Value, AccessError> {
    let ctx = AccessContext::current();
    let claims = extract_verified_claims(headers).ok_or(AccessError::Unauthenticated)?;
    let token: BTreeSet<String> = token_scopes(&claims).into_iter().collect();
    let accounts = claim_projects(&claims);

    let is_ci =
        crate::route_scopes::is_bridge_token(&claims, ctx.config.bridge_client_id.as_deref());
    let (who, allowed_in): (Who, AllowedIn) =
        if ctx.config.mode == ProjectAccessMode::Entitlements || is_ci {
            // The authz decides the sensitive scopes: for people in
            // entitlements mode, for CI tokens always.
            let (subject, decision) = evaluate(&ctx, &claims, None).await?;
            let projects = decision.projects;
            (
                Who {
                    username: subject.username,
                    caller: subject.caller,
                    mode: ctx.config.mode,
                    entitlements_updated_at: subject.entitlements_updated_at,
                    entitlements_expires_at: subject.entitlements_expires_at,
                },
                Box::new(move |account: &str| {
                    let mut allowed = projects.get(account).cloned().unwrap_or_default();
                    allowed.insert(SCOPE_READ.to_string());
                    allowed
                }),
            )
        } else {
            let (username, caller) =
                match identify_caller(&claims, ctx.config.bridge_client_id.as_deref()) {
                    Caller::Ci { principal } => (principal, "ci"),
                    Caller::Human { username } => {
                        // Claim mode does not key anything on the Cognito
                        // username, so fall back to the identity the gateway
                        // resolved (other IdPs may not issue one).
                        let username = username
                            .or_else(|| {
                                headers
                                    .get("x-auth-user")
                                    .and_then(|v| v.to_str().ok())
                                    .map(str::to_string)
                            })
                            .ok_or(AccessError::NoUsername)?;
                        (username, "human")
                    }
                };
            (
                Who {
                    username,
                    caller,
                    mode: ProjectAccessMode::Claim,
                    entitlements_updated_at: None,
                    entitlements_expires_at: None,
                },
                // The claim grants every action in every claimed project.
                Box::new(|_: &str| PROJECT_SCOPES.iter().map(|s| s.to_string()).collect()),
            )
        };

    let projects: Map<String, Value> = accounts
        .into_iter()
        .map(|account| {
            let entry = project_entry(&allowed_in(&account), &token);
            (account, entry)
        })
        .collect();

    Ok(json!({
        "username": who.username,
        "caller": who.caller,
        "project_access": who.mode.as_str(),
        "token_scopes": token,
        "projects": projects,
        "entitlements_updated_at": who.entitlements_updated_at,
        "entitlements_expires_at": who.entitlements_expires_at,
    }))
}
