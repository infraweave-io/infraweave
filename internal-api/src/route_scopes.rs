//! OAuth scope enforcement per route.
//!
//! Every route needs exactly one scope (see [`required_scopes`]):
//!
//! | Route                                              | Needs                  |
//! |----------------------------------------------------|------------------------|
//! | any other `GET`, `POST /api/v1/provider/download`  | `iw/read`      |
//! | `GET …/deployment_graph/…`, `…/change_record_graph/…` | `iw/graph`  |
//! | `GET /api/v1/logs/…`                               | `iw/logs`      |
//! | `GET …/change_record/…`, `…/change_records/…`, `/api/v1/plan/{project}/…` | `iw/changes` |
//! | `GET …/cost/…`, `…/costs/…`, `…/cost_tags/…`, `…/cost_resources/…` | `iw/cost` |
//! | `POST /api/v1/plan`                                | `iw/plan`      |
//! | `POST /api/v1/apply`                               | `iw/apply`     |
//! | `POST /api/v1/reapply`                             | `iw/reapply`   |
//! | `POST /api/v1/destroy`                             | `iw/destroy`   |
//! | `POST /api/v1/module/publish`                      | `iw/module:publish` |
//! | `POST /api/v1/stack/publish`                       | `iw/stack:publish` |
//! | `POST /api/v1/module/promote`                      | `iw/module:promote` |
//! | module deprecate                                   | `iw/module:deprecate` |
//! | `POST /api/v1/stack/promote`                       | `iw/stack:promote` |
//! | stack deprecate                                    | `iw/stack:deprecate` |
//! | `POST /api/v1/provider/publish`                    | `iw/provider:publish` |
//! | `POST /api/v1/policy/publish`                      | `iw/policy:publish` |
//! | `/api/v1/auth/token`, `/api/v1/auth/exchange`, `/api/v1/meta` | nothing (not JWT routes) |
//!
//! `GET /api/v1/auth/access` is a `GET`, so it needs `iw/read`. API
//! Gateway's `authorization_scopes` carry the same table.
//!
//! Any other non-`GET` route has no mapping and is denied to every caller the
//! check applies to, so a new write route must be added here before CI can
//! use it.
//!
//! Who the check applies to is set by `AUTH_SCOPE_ENFORCEMENT`:
//!
//! * `bridge` (default): only CI tokens minted by the token bridge, i.e. access
//!   tokens (`token_use == "access"`) whose `client_id` is `M2M_CLIENT_ID`.
//!   Human ID tokens carry no `scope` claim yet and pass unchecked.
//! * `all`: every request that carries verified JWT claims. Use once human
//!   tokens carry scopes; it duplicates the API Gateway route scopes as a
//!   second layer.
//!
//! Requests without verified claims (IAM-signed, unauthenticated, local mode)
//! are not checked here; the handlers' own authentication decides those.
//!
//! Claims are only ever read from the gateway-verified claims header, never by
//! decoding the bearer token.

use axum::{
    extract::{MatchedPath, Request},
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Json, Response},
};
use serde_json::{json, Value};

pub(crate) const SCOPE_READ: &str = "iw/read";
pub(crate) const SCOPE_PLAN: &str = "iw/plan";
pub(crate) const SCOPE_APPLY: &str = "iw/apply";
pub(crate) const SCOPE_REAPPLY: &str = "iw/reapply";
pub(crate) const SCOPE_DESTROY: &str = "iw/destroy";
pub(crate) const SCOPE_GRAPH: &str = "iw/graph";
pub(crate) const SCOPE_LOGS: &str = "iw/logs";
pub(crate) const SCOPE_CHANGES: &str = "iw/changes";
pub(crate) const SCOPE_COST: &str = "iw/cost";
pub(crate) const SCOPE_PUBLISH_MODULE: &str = "iw/module:publish";
pub(crate) const SCOPE_PUBLISH_STACK: &str = "iw/stack:publish";
pub(crate) const SCOPE_PUBLISH_PROVIDER: &str = "iw/provider:publish";
pub(crate) const SCOPE_PUBLISH_POLICY: &str = "iw/policy:publish";
/// Promote and deprecate change what release tracks serve, so they need their
/// own scope: a token that may publish to dev may not release.
pub(crate) const SCOPE_PROMOTE_MODULE: &str = "iw/module:promote";
pub(crate) const SCOPE_PROMOTE_STACK: &str = "iw/stack:promote";
pub(crate) const SCOPE_DEPRECATE_MODULE: &str = "iw/module:deprecate";
pub(crate) const SCOPE_DEPRECATE_STACK: &str = "iw/stack:deprecate";

/// The scopes held per project (AWS account); the access policy hands these
/// out. Publishing and promoting are per module or stack, not per account.
pub(crate) const PROJECT_SCOPES: [&str; 9] = [
    SCOPE_READ,
    SCOPE_GRAPH,
    SCOPE_LOGS,
    SCOPE_CHANGES,
    SCOPE_COST,
    SCOPE_PLAN,
    SCOPE_APPLY,
    SCOPE_REAPPLY,
    SCOPE_DESTROY,
];

/// Scopes a route accepts; holding any one of them is enough.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RouteScopes {
    /// Not a JWT route (token bridge, token exchange, region discovery).
    Exempt,
    AnyOf(&'static [&'static str]),
    /// A route with no mapping. Denied to everyone the check applies to.
    Unmapped,
}

/// Map a matched route template (as axum reports it in [`MatchedPath`]) to the
/// scopes it accepts.
pub(crate) fn required_scopes(method: &Method, route: &str) -> RouteScopes {
    match route {
        "/api/v1/auth/token" | "/api/v1/auth/exchange" | "/api/v1/meta" => {
            return RouteScopes::Exempt
        }
        _ => {}
    }

    if *method == Method::GET {
        return RouteScopes::AnyOf(match route {
            "/api/v1/deployment_graph/{project}/{region}/{*rest}"
            | "/api/v1/change_record_graph/{project}/{region}/{*rest}" => &[SCOPE_GRAPH],
            "/api/v1/logs/{project}/{region}/{job_id}" => &[SCOPE_LOGS],
            "/api/v1/change_record/{project}/{region}/{*rest}"
            | "/api/v1/change_records/{project}/{region}/{*rest}"
            | "/api/v1/plan/{project}/{region}/{*rest}" => &[SCOPE_CHANGES],
            "/api/v1/cost/{project}/{region}/{*rest}"
            | "/api/v1/costs/{project}/{region}"
            | "/api/v1/cost_tags/{project}/{region}"
            | "/api/v1/cost_resources/{project}/{region}" => &[SCOPE_COST],
            _ => &[SCOPE_READ],
        });
    }

    match (method.as_str(), route) {
        // Read-only despite the POST: returns provider content.
        ("POST", "/api/v1/provider/download") => RouteScopes::AnyOf(&[SCOPE_READ]),
        ("POST", "/api/v1/plan") => RouteScopes::AnyOf(&[SCOPE_PLAN]),
        ("POST", "/api/v1/apply") => RouteScopes::AnyOf(&[SCOPE_APPLY]),
        ("POST", "/api/v1/reapply") => RouteScopes::AnyOf(&[SCOPE_REAPPLY]),
        ("POST", "/api/v1/destroy") => RouteScopes::AnyOf(&[SCOPE_DESTROY]),
        ("POST", "/api/v1/module/publish") => RouteScopes::AnyOf(&[SCOPE_PUBLISH_MODULE]),
        ("POST", "/api/v1/stack/publish") => RouteScopes::AnyOf(&[SCOPE_PUBLISH_STACK]),
        ("POST", "/api/v1/module/promote") => RouteScopes::AnyOf(&[SCOPE_PROMOTE_MODULE]),
        ("PUT", "/api/v1/module/{track}/{module}/{version}/deprecate") => {
            RouteScopes::AnyOf(&[SCOPE_DEPRECATE_MODULE])
        }
        ("POST", "/api/v1/stack/promote") => RouteScopes::AnyOf(&[SCOPE_PROMOTE_STACK]),
        ("PUT", "/api/v1/stack/{track}/{stack}/{version}/deprecate") => {
            RouteScopes::AnyOf(&[SCOPE_DEPRECATE_STACK])
        }
        ("POST", "/api/v1/provider/publish") => RouteScopes::AnyOf(&[SCOPE_PUBLISH_PROVIDER]),
        ("POST", "/api/v1/policy/publish") => RouteScopes::AnyOf(&[SCOPE_PUBLISH_POLICY]),
        _ => RouteScopes::Unmapped,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnforcementMode {
    /// Only tokens minted by the CI token bridge.
    Bridge,
    /// Every caller with verified JWT claims.
    All,
}

#[derive(Debug, Clone)]
pub(crate) struct ScopePolicy {
    pub mode: EnforcementMode,
    /// `M2M_CLIENT_ID`; `None` when the bridge is not configured.
    pub bridge_client_id: Option<String>,
}

impl ScopePolicy {
    fn from_env() -> Self {
        let mode = match std::env::var("AUTH_SCOPE_ENFORCEMENT")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "all" => EnforcementMode::All,
            "" | "bridge" => EnforcementMode::Bridge,
            other => {
                // Unknown values must not silently weaken the check; "all" is
                // the stricter of the two.
                log::error!(
                    "Unknown AUTH_SCOPE_ENFORCEMENT '{}'; enforcing scopes for all callers",
                    other
                );
                EnforcementMode::All
            }
        };
        let bridge_client_id = bridge_client_id_from_env();
        ScopePolicy {
            mode,
            bridge_client_id,
        }
    }

    /// Whether the check applies to a caller with these verified claims.
    pub(crate) fn applies_to(&self, claims: &Value) -> bool {
        match self.mode {
            EnforcementMode::All => true,
            EnforcementMode::Bridge => is_bridge_token(claims, self.bridge_client_id.as_deref()),
        }
    }
}

/// `M2M_CLIENT_ID`, the token bridge's Cognito client; `None` when unset.
pub(crate) fn bridge_client_id_from_env() -> Option<String> {
    std::env::var("M2M_CLIENT_ID")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// A CI token minted by the token bridge: an access token issued to the
/// bridge client. Everything else with verified claims is a human.
pub(crate) fn is_bridge_token(claims: &Value, bridge_client_id: Option<&str>) -> bool {
    let Some(bridge_client_id) = bridge_client_id else {
        return false;
    };
    claims.get("token_use").and_then(Value::as_str) == Some("access")
        && claims.get("client_id").and_then(Value::as_str) == Some(bridge_client_id)
}

/// The token's scopes. Cognito (and RFC 8693) use a space-delimited `scope`
/// string; some issuers use a `scp` array. Both are accepted.
pub(crate) fn token_scopes(claims: &Value) -> Vec<String> {
    let mut scopes = Vec::new();
    for key in ["scope", "scp"] {
        match claims.get(key) {
            Some(Value::String(s)) => scopes.extend(s.split_whitespace().map(str::to_string)),
            Some(Value::Array(items)) => {
                scopes.extend(items.iter().filter_map(Value::as_str).map(str::to_string))
            }
            _ => {}
        }
    }
    scopes
}

/// Decide one request. `Ok` lets it through; `Err` carries the message for a
/// 403.
pub(crate) fn check(
    policy: &ScopePolicy,
    claims: &Value,
    method: &Method,
    route: Option<&str>,
) -> Result<(), String> {
    if !policy.applies_to(claims) {
        return Ok(());
    }

    let required = match route {
        Some(route) => required_scopes(method, route),
        None => RouteScopes::Unmapped,
    };

    match required {
        RouteScopes::Exempt => Ok(()),
        RouteScopes::Unmapped => Err(format!(
            "{} {} has no scope mapping and is not available to this token",
            method,
            route.unwrap_or("<unmatched route>")
        )),
        RouteScopes::AnyOf(accepted) => {
            let held = token_scopes(claims);
            if accepted.iter().any(|s| held.iter().any(|h| h == s)) {
                Ok(())
            } else {
                Err(format!(
                    "Token lacks the scope for {} {}: needs one of [{}], has [{}]",
                    method,
                    route.unwrap_or_default(),
                    accepted.join(", "),
                    held.join(", ")
                ))
            }
        }
    }
}

/// Router-wide middleware. Must be added with `Router::layer` so axum has
/// already matched the route and put [`MatchedPath`] in the extensions.
pub(crate) async fn scope_middleware(request: Request, next: Next) -> Response {
    let Some(claims) = crate::http_authz::extract_verified_claims(request.headers()) else {
        return next.run(request).await;
    };

    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_string());

    if let Err(message) = check(
        &ScopePolicy::from_env(),
        &claims,
        request.method(),
        route.as_deref(),
    ) {
        log::warn!("Scope check denied request: {}", message);
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "insufficient_scope", "error_description": message })),
        )
            .into_response();
    }

    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRIDGE: &str = "bridge-client-id";

    fn bridge_policy() -> ScopePolicy {
        ScopePolicy {
            mode: EnforcementMode::Bridge,
            bridge_client_id: Some(BRIDGE.to_string()),
        }
    }

    fn bridge_token(scope: &str) -> Value {
        json!({
            "token_use": "access",
            "client_id": BRIDGE,
            "sub": BRIDGE,
            "scope": scope,
            "infraweave:principal": "github:example-org/repo",
        })
    }

    fn human_id_token() -> Value {
        json!({
            "token_use": "id",
            "aud": "human-client-id",
            "email": "someone@example.com",
            "custom:allowed_projects": "111111111111",
        })
    }

    #[test]
    fn route_mapping() {
        use RouteScopes::*;
        let cases: &[(Method, &str, RouteScopes)] = &[
            (Method::GET, "/api/v1/modules", AnyOf(&[SCOPE_READ])),
            (
                Method::GET,
                "/api/v1/deployments/{project}/{region}",
                AnyOf(&[SCOPE_READ]),
            ),
            (
                Method::GET,
                "/api/v1/events/{project}/{region}/{*rest}",
                AnyOf(&[SCOPE_READ]),
            ),
            (
                Method::GET,
                "/api/v1/deployment_graph/{project}/{region}/{*rest}",
                AnyOf(&[SCOPE_GRAPH]),
            ),
            (
                Method::GET,
                "/api/v1/change_record_graph/{project}/{region}/{*rest}",
                AnyOf(&[SCOPE_GRAPH]),
            ),
            (
                Method::GET,
                "/api/v1/logs/{project}/{region}/{job_id}",
                AnyOf(&[SCOPE_LOGS]),
            ),
            (
                Method::GET,
                "/api/v1/plan/{project}/{region}/{*rest}",
                AnyOf(&[SCOPE_CHANGES]),
            ),
            (
                Method::GET,
                "/api/v1/change_record/{project}/{region}/{*rest}",
                AnyOf(&[SCOPE_CHANGES]),
            ),
            (
                Method::GET,
                "/api/v1/change_records/{project}/{region}/{*rest}",
                AnyOf(&[SCOPE_CHANGES]),
            ),
            (
                Method::GET,
                "/api/v1/costs/{project}/{region}",
                AnyOf(&[SCOPE_COST]),
            ),
            (
                Method::GET,
                "/api/v1/cost_resources/{project}/{region}",
                AnyOf(&[SCOPE_COST]),
            ),
            (
                Method::POST,
                "/api/v1/provider/download",
                AnyOf(&[SCOPE_READ]),
            ),
            (Method::POST, "/api/v1/plan", AnyOf(&[SCOPE_PLAN])),
            (Method::POST, "/api/v1/apply", AnyOf(&[SCOPE_APPLY])),
            (Method::POST, "/api/v1/destroy", AnyOf(&[SCOPE_DESTROY])),
            (Method::POST, "/api/v1/reapply", AnyOf(&[SCOPE_REAPPLY])),
            (
                Method::POST,
                "/api/v1/module/publish",
                AnyOf(&[SCOPE_PUBLISH_MODULE]),
            ),
            (
                Method::POST,
                "/api/v1/stack/publish",
                AnyOf(&[SCOPE_PUBLISH_STACK]),
            ),
            (
                Method::POST,
                "/api/v1/provider/publish",
                AnyOf(&[SCOPE_PUBLISH_PROVIDER]),
            ),
            (
                Method::POST,
                "/api/v1/policy/publish",
                AnyOf(&[SCOPE_PUBLISH_POLICY]),
            ),
            (
                Method::POST,
                "/api/v1/module/promote",
                AnyOf(&[SCOPE_PROMOTE_MODULE]),
            ),
            (
                Method::POST,
                "/api/v1/stack/promote",
                AnyOf(&[SCOPE_PROMOTE_STACK]),
            ),
            (
                Method::PUT,
                "/api/v1/module/{track}/{module}/{version}/deprecate",
                AnyOf(&[SCOPE_DEPRECATE_MODULE]),
            ),
            (
                Method::PUT,
                "/api/v1/stack/{track}/{stack}/{version}/deprecate",
                AnyOf(&[SCOPE_DEPRECATE_STACK]),
            ),
            (Method::POST, "/api/v1/auth/exchange", Exempt),
            (Method::POST, "/api/v1/auth/token", Exempt),
            (Method::GET, "/api/v1/meta", Exempt),
            (Method::GET, "/api/v1/auth/access", AnyOf(&[SCOPE_READ])),
            (Method::POST, "/api/v1/something/new", Unmapped),
            (Method::DELETE, "/api/v1/modules", Unmapped),
        ];
        for (method, route, expected) in cases {
            assert_eq!(
                &required_scopes(method, route),
                expected,
                "{} {}",
                method,
                route
            );
        }
    }

    #[test]
    fn plan_scope_allows_plan_and_reads_only() {
        let policy = bridge_policy();
        let claims = bridge_token("iw/read iw/plan");

        assert!(check(&policy, &claims, &Method::POST, Some("/api/v1/plan")).is_ok());
        assert!(check(&policy, &claims, &Method::GET, Some("/api/v1/modules")).is_ok());
        for route in ["/api/v1/apply", "/api/v1/destroy", "/api/v1/reapply"] {
            assert!(
                check(&policy, &claims, &Method::POST, Some(route)).is_err(),
                "{} must need its own scope",
                route
            );
        }
        assert!(check(
            &policy,
            &claims,
            &Method::POST,
            Some("/api/v1/module/publish")
        )
        .is_err());
    }

    #[test]
    fn each_deployment_action_needs_its_own_scope() {
        let policy = bridge_policy();
        let routes = [
            ("/api/v1/plan", SCOPE_PLAN),
            ("/api/v1/apply", SCOPE_APPLY),
            ("/api/v1/reapply", SCOPE_REAPPLY),
            ("/api/v1/destroy", SCOPE_DESTROY),
        ];
        for (_, scope) in routes {
            let claims = bridge_token(scope);
            for (route, needed) in routes {
                assert_eq!(
                    check(&policy, &claims, &Method::POST, Some(route)).is_ok(),
                    scope == needed,
                    "{} with {}",
                    route,
                    scope
                );
            }
            // No scope implies read.
            assert!(check(&policy, &claims, &Method::GET, Some("/api/v1/modules")).is_err());
        }
    }

    #[test]
    fn publishing_and_promoting_need_the_scope_of_their_kind() {
        let policy = bridge_policy();
        let routes = [
            (Method::POST, "/api/v1/module/publish", SCOPE_PUBLISH_MODULE),
            (Method::POST, "/api/v1/module/promote", SCOPE_PROMOTE_MODULE),
            (
                Method::PUT,
                "/api/v1/module/{track}/{module}/{version}/deprecate",
                SCOPE_DEPRECATE_MODULE,
            ),
            (Method::POST, "/api/v1/stack/publish", SCOPE_PUBLISH_STACK),
            (Method::POST, "/api/v1/stack/promote", SCOPE_PROMOTE_STACK),
            (
                Method::PUT,
                "/api/v1/stack/{track}/{stack}/{version}/deprecate",
                SCOPE_DEPRECATE_STACK,
            ),
            (
                Method::POST,
                "/api/v1/provider/publish",
                SCOPE_PUBLISH_PROVIDER,
            ),
            (Method::POST, "/api/v1/policy/publish", SCOPE_PUBLISH_POLICY),
        ];
        for (_, _, scope) in &routes {
            let claims = bridge_token(scope);
            for (method, route, needed) in &routes {
                assert_eq!(
                    check(&policy, &claims, method, Some(route)).is_ok(),
                    scope == needed,
                    "{} {} with {}",
                    method,
                    route,
                    scope
                );
            }
        }
        // The old catch-all publish scope grants nothing.
        assert!(check(
            &policy,
            &bridge_token("iw/publish"),
            &Method::POST,
            Some("/api/v1/stack/publish")
        )
        .is_err());
    }

    #[test]
    fn sensitive_reads_need_their_own_scope() {
        let policy = bridge_policy();
        let reads = [
            (
                "/api/v1/deployment_graph/{project}/{region}/{*rest}",
                SCOPE_GRAPH,
            ),
            ("/api/v1/logs/{project}/{region}/{job_id}", SCOPE_LOGS),
            (
                "/api/v1/change_records/{project}/{region}/{*rest}",
                SCOPE_CHANGES,
            ),
            ("/api/v1/costs/{project}/{region}", SCOPE_COST),
        ];
        let read_only = bridge_token("iw/read");
        for (route, scope) in reads {
            assert!(
                check(&policy, &read_only, &Method::GET, Some(route)).is_err(),
                "{}",
                route
            );
            assert!(
                check(&policy, &bridge_token(scope), &Method::GET, Some(route)).is_ok(),
                "{}",
                route
            );
        }
    }

    #[test]
    fn bridge_tokens_are_denied_unmapped_and_unmatched_routes() {
        let policy = bridge_policy();
        let claims =
            bridge_token("iw/read iw/plan iw/apply iw/reapply iw/destroy iw/module:publish");
        assert!(check(
            &policy,
            &claims,
            &Method::POST,
            Some("/api/v1/something/new")
        )
        .is_err());
        assert!(check(&policy, &claims, &Method::POST, None).is_err());
    }

    #[test]
    fn scope_matching_is_exact() {
        let policy = bridge_policy();
        for scope in [
            "iw/applyer",
            "infraweave",
            "apply",
            "INFRAWEAVE/APPLY",
            "iw/deploy",
            "",
        ] {
            assert!(
                check(
                    &policy,
                    &bridge_token(scope),
                    &Method::POST,
                    Some("/api/v1/apply")
                )
                .is_err(),
                "scope {:?} must not grant apply",
                scope
            );
        }
        let mut no_scope = bridge_token("");
        no_scope.as_object_mut().unwrap().remove("scope");
        assert!(check(&policy, &no_scope, &Method::GET, Some("/api/v1/modules")).is_err());
    }

    #[test]
    fn scp_array_is_accepted() {
        let claims = json!({ "scp": ["iw/read", "iw/apply"] });
        assert_eq!(
            token_scopes(&claims),
            vec!["iw/read".to_string(), "iw/apply".to_string()]
        );
    }

    #[test]
    fn bridge_mode_skips_humans_and_other_clients() {
        let policy = bridge_policy();
        // Human ID token: no scope claim, still allowed in bridge mode.
        assert!(check(
            &policy,
            &human_id_token(),
            &Method::POST,
            Some("/api/v1/apply")
        )
        .is_ok());

        // An access token from another client is not a bridge token.
        let mut other = bridge_token("");
        other["client_id"] = json!("human-client-id");
        assert!(check(&policy, &other, &Method::POST, Some("/api/v1/apply")).is_ok());

        // An ID token that happens to name the bridge client is not an access token.
        let mut id_token = bridge_token("");
        id_token["token_use"] = json!("id");
        assert!(check(&policy, &id_token, &Method::POST, Some("/api/v1/apply")).is_ok());
    }

    #[test]
    fn bridge_mode_without_bridge_client_checks_nothing() {
        let policy = ScopePolicy {
            mode: EnforcementMode::Bridge,
            bridge_client_id: None,
        };
        assert!(check(
            &policy,
            &bridge_token(""),
            &Method::POST,
            Some("/api/v1/apply")
        )
        .is_ok());
    }

    #[test]
    fn all_mode_checks_humans_too() {
        let policy = ScopePolicy {
            mode: EnforcementMode::All,
            bridge_client_id: Some(BRIDGE.to_string()),
        };
        assert!(check(
            &policy,
            &human_id_token(),
            &Method::GET,
            Some("/api/v1/modules")
        )
        .is_err());

        let mut human_access = human_id_token();
        human_access["token_use"] = json!("access");
        human_access["scope"] = json!("openid iw/read iw/apply");
        assert!(check(&policy, &human_access, &Method::POST, Some("/api/v1/apply")).is_ok());
        assert!(check(
            &policy,
            &human_access,
            &Method::POST,
            Some("/api/v1/module/publish")
        )
        .is_err());

        // Exempt routes stay exempt.
        assert!(check(
            &policy,
            &human_id_token(),
            &Method::GET,
            Some("/api/v1/meta")
        )
        .is_ok());
    }
}
