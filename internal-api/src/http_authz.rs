use axum::{
    extract::{MatchedPath, Path, Request},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Json, Response},
};
use serde_json::{json, Value};
use std::collections::HashMap;

use crate::runtime::AuthMode;

pub(crate) async fn auth_middleware(
    mode: AuthMode,
    headers: HeaderMap,
    Path(params): Path<HashMap<String, String>>,
    request: Request,
    next: Next,
) -> Response {
    if let Err(e) = ensure_authenticated_user(mode, &headers) {
        return e.into_response();
    }

    if let Some(project_param) = params.get("project") {
        // Every route behind this middleware with a {project} is a read: a
        // plain read, or a sensitive read (graph, logs, changes, cost) that the
        // access policy also checks.
        let action = read_action(&request);
        for project in project_param.split(',') {
            let p = project.trim();
            if !p.is_empty() {
                if let Err(e) =
                    crate::access::ensure_project_access(mode, &headers, p, action).await
                {
                    return e.into_response();
                }
            }
        }
    }

    next.run(request).await
}

/// The read action of a matched route, from its scope in `route_scopes.rs`.
fn read_action(request: &Request) -> crate::access::Action {
    use crate::access::Action;
    use crate::route_scopes::{required_scopes, RouteScopes};
    request
        .extensions()
        .get::<MatchedPath>()
        .and_then(
            |route| match required_scopes(request.method(), route.as_str()) {
                RouteScopes::AnyOf(scopes) => scopes.first().copied(),
                _ => None,
            },
        )
        .and_then(Action::for_scope)
        .filter(|action| !action.is_deployment())
        .unwrap_or(Action::Read)
}

/// Extract and decode JWT token from Authorization header without signature validation.
/// We only read the claims without verifying the signature; the signature is validated
/// upstream by the platform (API Gateway on AWS, or Azure App Service EasyAuth on Azure)
/// before the request ever reaches this service.
pub(crate) fn extract_jwt_claims(headers: &HeaderMap) -> Option<Value> {
    if let Some(claims) = extract_verified_claims(headers) {
        return Some(claims);
    }

    let auth_header = headers.get("authorization").and_then(|v| v.to_str().ok())?;
    let token = auth_header
        .strip_prefix("Bearer ")
        .or_else(|| auth_header.strip_prefix("bearer "))?;

    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        log::warn!("Invalid JWT format: expected 3 parts, got {}", parts.len());
        return None;
    }

    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let payload_bytes = match URL_SAFE_NO_PAD.decode(parts[1]) {
        Ok(bytes) => bytes,
        Err(e) => {
            log::warn!("Failed to decode JWT payload: {}", e);
            return None;
        }
    };

    match serde_json::from_slice(&payload_bytes) {
        Ok(claims) => Some(claims),
        Err(e) => {
            log::error!("Failed to parse JWT claims as JSON: {}", e);
            None
        }
    }
}

pub(crate) fn extract_verified_claims(headers: &HeaderMap) -> Option<Value> {
    let claims_header = headers
        .get("x-infraweave-verified-claims")
        .and_then(|v| v.to_str().ok())?;

    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

    let payload_bytes = match URL_SAFE_NO_PAD.decode(claims_header) {
        Ok(bytes) => bytes,
        Err(e) => {
            log::warn!(
                "Failed to decode x-infraweave-verified-claims header: {}",
                e
            );
            return None;
        }
    };

    match serde_json::from_slice(&payload_bytes) {
        Ok(claims) => Some(claims),
        Err(e) => {
            log::error!(
                "Failed to parse x-infraweave-verified-claims as JSON: {}",
                e
            );
            None
        }
    }
}

/// Claim-based project access (`AUTH_PROJECT_ACCESS=claim`): the token's
/// allowed-projects claim grants the project for every action. Routes call
/// [`crate::access::ensure_project_access`], which delegates here in claim
/// mode, for CI tokens and for requests without an authenticated user.
pub(crate) async fn ensure_access(
    mode: AuthMode,
    headers: &HeaderMap,
    project_id: &str,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    if let Some(_user_id) = headers.get("x-auth-user").and_then(|v| v.to_str().ok()) {
        if let Some(claims) = extract_jwt_claims(headers) {
            let claim_key = crate::auth_handler::allowed_projects_claim_key();
            if let Some(allowed_projects_str) = claims.get(&claim_key).and_then(|v| v.as_str()) {
                let allowed_projects: Vec<String> = allowed_projects_str
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();

                if allowed_projects.contains(&project_id.to_string()) {
                    return Ok(());
                }

                return Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "error": "Access denied to this project"
                    })),
                ));
            }
        }

        log::warn!(
            "User has no '{}' claim in JWT; denying access to project",
            crate::auth_handler::allowed_projects_claim_key(),
        );
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "Access denied: no allowed_projects claim found in token"
            })),
        ))
    } else {
        mode.project_access(project_id)
    }
}

fn ensure_authenticated_user(
    mode: AuthMode,
    headers: &HeaderMap,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    if headers
        .get("x-auth-user")
        .and_then(|v| v.to_str().ok())
        .is_some()
    {
        return Ok(());
    }

    mode.authenticated_route()
}

/// Ensure the authenticated user may publish, promote or deprecate a specific
/// resource, as the Rego publish policy decides.
pub(crate) async fn ensure_publish_access(
    mode: AuthMode,
    headers: &HeaderMap,
    request: &crate::publish_auth::PublishRequest<'_>,
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    let resource_desc = request.describe();

    if let Some(claims) = extract_verified_claims(headers) {
        if crate::publish_auth::check_publish(&claims, request).await {
            log::info!(
                "User authorized to {} {} via Rego policy",
                request.action,
                resource_desc
            );
            return Ok(());
        }

        log::warn!(
            "User has no matching {} grant for {}",
            request.action,
            resource_desc
        );
        // The policy's location and contents are for operators (see the log
        // line above); the caller learns only what was refused.
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "insufficient_access",
                "error_description": format!(
                    "You may not {} {}: the publish policy has no grant for it. Ask an InfraWeave admin to add one.",
                    request.action, resource_desc
                )
            })),
        ))
    } else {
        mode.publish(&resource_desc)
    }
}
