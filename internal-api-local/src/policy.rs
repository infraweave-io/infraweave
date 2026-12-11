//! The auth policy of the local development server: requests without a user
//! are let through, scoped by `LOCAL_ALLOWED_PROJECTS`.
//!
//! It lives in this package, not in internal-api, so the deployed binaries
//! never link it.

use axum::{http::StatusCode, Json};
use internal_api::{AuthMode, AuthRejection, MissingUserPolicy};
use serde_json::{json, Value};

/// The [`AuthMode`] `internal-api-local` builds its router with.
pub const LOCAL_BYPASS: AuthMode = AuthMode::new(&LocalBypass);

/// Lets requests without `x-auth-user` through. Local development only.
pub struct LocalBypass;

impl MissingUserPolicy for LocalBypass {
    fn project_access(&self, project_id: &str) -> Result<(), AuthRejection> {
        if local_project_allowed(project_id) {
            log::warn!(
                "Missing x-auth-user header, allowing access to project {} (LOCAL MODE ONLY)",
                project_id
            );
            Ok(())
        } else {
            log::warn!(
                "Project {} not in LOCAL_ALLOWED_PROJECTS; denying access (LOCAL MODE ONLY)",
                project_id
            );
            Err((
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "Access denied: project not in LOCAL_ALLOWED_PROJECTS"
                })),
            ))
        }
    }

    fn authenticated_route(&self) -> Result<(), AuthRejection> {
        log::warn!(
            "Missing x-auth-user header, allowing authenticated-only route (LOCAL MODE ONLY)"
        );
        Ok(())
    }

    fn publish(&self, resource: &str) -> Result<(), AuthRejection> {
        log::warn!(
            "Missing x-auth-user header, allowing publish access to {} (LOCAL MODE ONLY)",
            resource
        );
        Ok(())
    }

    fn scope_user(&self) -> Result<String, AuthRejection> {
        log::warn!("Missing x-auth-user header, using 'local-user' (LOCAL MODE ONLY)");
        Ok("local-user".to_string())
    }

    /// Locally there is no JWT to carry an `allowed_projects` claim, so fall
    /// back to `LOCAL_ALLOWED_PROJECTS`. An explicit list scopes access;
    /// unset/`*` allows all projects (modelled as "no auth filtering" by
    /// dropping `user_id`, which `handlers::get_projects` treats as unrestricted).
    fn adjust_project_scope(&self, payload: &mut Value) {
        if payload.get("allowed_projects").is_some() {
            return;
        }
        match local_allowed_projects() {
            Some(list) => {
                log::warn!(
                    "Applying {} LOCAL_ALLOWED_PROJECTS (LOCAL MODE ONLY)",
                    list.len()
                );
                payload["allowed_projects"] = json!(list);
            }
            None => {
                log::warn!(
                    "LOCAL_ALLOWED_PROJECTS unset or '*'; returning all projects (LOCAL MODE ONLY)"
                );
                if let Some(obj) = payload.as_object_mut() {
                    obj.remove("user_id");
                }
            }
        }
    }
}

/// Local-only project access list, read from `LOCAL_ALLOWED_PROJECTS`.
///
/// Locally there is no JWT to carry an `allowed_projects` claim, so this env
/// var stands in for it. Returns `None` when access to *all* projects
/// is allowed (the var is unset, empty, or `*`); returns `Some(list)` to scope
/// access to a specific comma-separated set of project IDs.
///
/// Only in this package, so it can never widen access in a deployed binary.
pub fn local_allowed_projects() -> Option<Vec<String>> {
    match std::env::var("LOCAL_ALLOWED_PROJECTS") {
        Ok(v) => {
            let trimmed = v.trim();
            if trimmed.is_empty() || trimmed == "*" {
                None
            } else {
                Some(
                    trimmed
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect(),
                )
            }
        }
        Err(_) => None,
    }
}

/// Whether the given project is allowed under the local project access list.
///
/// `true` when all projects are allowed (see [`local_allowed_projects`]) or
/// when `project_id` is in the configured list.
pub fn local_project_allowed(project_id: &str) -> bool {
    match local_allowed_projects() {
        None => true,
        Some(list) => list.iter().any(|p| p == project_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_user_gets_the_local_user() {
        assert_eq!(LOCAL_BYPASS.scope_user().unwrap(), "local-user");
        assert!(LOCAL_BYPASS.authenticated_route().is_ok());
    }
}
