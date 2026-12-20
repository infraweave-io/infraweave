//! Non-2xx API responses as user-facing errors.
//!
//! Every authenticated call in [`crate::client`] turns a failed response into
//! an [`ApiError`], so access-model errors (`insufficient_access`) read the same
//! in every command.

use serde_json::Value;
use std::fmt;

/// A non-2xx response from the InfraWeave API.
///
/// `Display` is the message shown to the user. For responses that are not
/// access-model errors it keeps the historic
/// `API request failed with status <code> <reason>: <body>` text, which some
/// callers match on (e.g. `status 404`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub body: String,
}

impl ApiError {
    pub fn new(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
        }
    }

    fn json_field(&self, name: &str) -> Option<String> {
        let body: Value = serde_json::from_str(&self.body).ok()?;
        body.get(name)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    /// The description when this is a 403 `insufficient_access` (the
    /// project does not give the caller the scope this action needs).
    fn insufficient_access(&self) -> Option<String> {
        if self.status != 403 || self.json_field("error").as_deref() != Some("insufficient_access")
        {
            return None;
        }
        Some(self.json_field("error_description").unwrap_or_else(|| {
            let scope = self
                .json_field("required_scope")
                .map(|s| format!(" ({})", s))
                .unwrap_or_default();
            format!(
                "Your access in this project does not allow this action{}",
                scope
            )
        }))
    }

    /// API Gateway's own 403 (`{"message":"Forbidden"}`): the token lacks the
    /// route's scope; the Lambda never ran.
    fn gateway_forbidden(&self) -> bool {
        self.status == 403 && self.json_field("message").as_deref() == Some("Forbidden")
    }

    fn status_text(&self) -> String {
        reqwest::StatusCode::from_u16(self.status)
            .map(|s| s.to_string())
            .unwrap_or_else(|_| self.status.to_string())
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.status == 401 {
            return write!(
                f,
                "Authentication failed (401 Unauthorized). Your token may have expired. \
                 Please run 'infraweave login' to re-authenticate.\nServer response: {}",
                self.body
            );
        }
        if let Some(description) = self.insufficient_access() {
            return write!(f, "{}", description);
        }
        if self.status == 403
            && self.json_field("error").as_deref() == Some("reauthentication_required")
        {
            return write!(
                f,
                "This needs a sign-in from the last 60 minutes. Run 'infraweave login --scope <scope>' \
                 (e.g. 'infraweave login --scope iw/apply') and try again."
            );
        }
        if self.gateway_forbidden() {
            return write!(
                f,
                "Forbidden: your sign-in does not have the scope this needs. Sign in with it: \
                 'infraweave login --scope <scope>', e.g. iw/plan, iw/apply, iw/reapply, iw/destroy, \
                 iw/module:publish, iw/module:promote, iw/module:deprecate, iw/stack:publish, \
                 iw/stack:promote, iw/stack:deprecate, iw/provider:publish or iw/policy:publish."
            );
        }
        write!(
            f,
            "API request failed with status {}: {}",
            self.status_text(),
            self.body
        )
    }
}

impl std::error::Error for ApiError {}

#[cfg(test)]
mod tests {
    use super::*;

    const INSUFFICIENT_ACCESS_BODY: &str = r#"{"error":"insufficient_access","error_description":"Your access in 111111111111 (ReadOnlyAccess) allows iw/read; apply needs iw/apply","project":"111111111111","scopes":["iw/read"],"required_scope":"iw/apply"}"#;

    #[test]
    fn insufficient_access_prints_description() {
        let err = ApiError::new(403, INSUFFICIENT_ACCESS_BODY);
        assert_eq!(
            err.to_string(),
            "Your access in 111111111111 (ReadOnlyAccess) allows iw/read; apply needs iw/apply"
        );
    }

    #[test]
    fn insufficient_access_without_description_has_a_fallback() {
        let err = ApiError::new(403, r#"{"error":"insufficient_access"}"#);
        assert_eq!(
            err.to_string(),
            "Your access in this project does not allow this action"
        );
        let err = ApiError::new(
            403,
            r#"{"error":"insufficient_access","required_scope":"iw/destroy"}"#,
        );
        assert_eq!(
            err.to_string(),
            "Your access in this project does not allow this action (iw/destroy)"
        );
    }

    #[test]
    fn reauthentication_and_gateway_403_explain_the_scope() {
        let err = ApiError::new(
            403,
            r#"{"error":"reauthentication_required","error_description":"x"}"#,
        );
        assert!(
            err.to_string().contains("infraweave login --scope"),
            "{}",
            err
        );
        let err = ApiError::new(403, r#"{"message":"Forbidden"}"#);
        assert!(
            err.to_string()
                .starts_with("Forbidden: your sign-in does not have the scope"),
            "{}",
            err
        );
        assert!(
            err.to_string().contains("infraweave login --scope"),
            "{}",
            err
        );
        // Other 403s keep the raw body.
        let err = ApiError::new(403, r#"{"error":"Access denied to this project"}"#);
        assert!(
            err.to_string()
                .starts_with("API request failed with status 403"),
            "{}",
            err
        );
    }

    #[test]
    fn access_codes_only_apply_to_403() {
        let err = ApiError::new(400, INSUFFICIENT_ACCESS_BODY);
        assert!(err
            .to_string()
            .starts_with("API request failed with status 400 Bad Request: {"));
    }

    #[test]
    fn other_errors_keep_the_generic_message() {
        let err = ApiError::new(403, r#"{"error":"Access denied to this project"}"#);
        assert_eq!(
            err.to_string(),
            r#"API request failed with status 403 Forbidden: {"error":"Access denied to this project"}"#
        );
        let err = ApiError::new(404, "not json");
        assert_eq!(
            err.to_string(),
            "API request failed with status 404 Not Found: not json"
        );
        assert!(crate::client::is_not_found_error(&anyhow::Error::new(err)));
        assert!(ApiError::new(401, "x")
            .to_string()
            .starts_with("Authentication failed (401 Unauthorized)."));
    }
}
