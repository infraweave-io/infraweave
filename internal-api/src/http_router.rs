use axum::{
    extract::{Extension, Path, Query},
    http::{HeaderMap, HeaderName, Method, StatusCode},
    middleware,
    response::{IntoResponse, Json},
    routing::{get, post, put},
    Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use tower_http::cors::{Any, CorsLayer};

use crate::deployment_routes::{
    apply_deployment_from_body, destroy_deployment_from_body, plan_deployment_from_body,
    reapply_deployment_from_body,
};
use crate::handlers;
use crate::http_authz::auth_middleware;
use crate::http_response::handle_result;
use crate::publish_routes::{
    deprecate_module, deprecate_stack, download_provider, promote_module, promote_stack,
    publish_module, publish_policy, publish_provider, publish_stack,
};
use crate::runtime::AuthMode;

// Swagger UI and the generated OpenAPI document are only compiled in with the
// `swagger` feature, so builds without it are untouched. The feature is
// orthogonal to aws/azure and can be combined with any of them.
#[cfg(feature = "swagger")]
use utoipa::OpenApi;
#[cfg(feature = "swagger")]
use utoipa_swagger_ui::SwaggerUi;

#[cfg(feature = "swagger")]
#[derive(OpenApi)]
#[openapi(
    info(
        title = "InfraWeave Internal API",
        description = "HTTP API for InfraWeave. Served with interactive Swagger UI when \
                       built with the `swagger` feature."
    ),
    paths(
        // Meta / auth
        get_meta_info,
        handle_auth_token,
        handle_auth_exchange,
        crate::access::routes::handle_access,
        // Deployments
        describe_deployment,
        describe_plan_deployment,
        get_deployments,
        get_deployments_for_module,
        get_deployments_for_module_globally,
        get_fleet_deployments,
        get_deployments_history,
        get_events,
        get_deployment_graph,
        get_deployment_cost,
        get_account_costs,
        get_resource_costs,
        get_cost_tag_keys,
        crate::deployment_routes::apply_deployment_from_body,
        crate::deployment_routes::plan_deployment_from_body,
        crate::deployment_routes::reapply_deployment_from_body,
        crate::deployment_routes::destroy_deployment_from_body,
        // Jobs
        read_logs,
        get_job_status_http,
        // Change records
        get_change_records,
        get_change_record,
        get_change_record_graph,
        // Modules
        get_modules,
        get_module_version,
        get_module_download_url,
        get_all_versions_for_module,
        // Stacks
        get_stacks,
        get_stack_version,
        get_stack_download_url,
        get_all_versions_for_stack,
        // Providers
        get_providers,
        get_provider_version,
        get_provider_download_url,
        crate::publish_routes::download_provider,
        // Policies
        get_policies,
        get_policy_version,
        // Projects
        get_projects,
        // Publish
        crate::publish_routes::publish_module,
        crate::publish_routes::publish_stack,
        crate::publish_routes::publish_provider,
        crate::publish_routes::publish_policy,
        crate::publish_routes::deprecate_module,
        crate::publish_routes::deprecate_stack,
        crate::publish_routes::promote_module,
        crate::publish_routes::promote_stack,
    ),
    tags(
        (name = "meta", description = "Service metadata and region discovery"),
        (name = "auth", description = "OIDC token bridge and caller info"),
        (name = "deployments", description = "Deployment lifecycle and queries"),
        (name = "jobs", description = "Job status and logs"),
        (name = "change_records", description = "Change record queries"),
        (name = "modules", description = "Module registry"),
        (name = "stacks", description = "Stack registry"),
        (name = "providers", description = "Provider registry"),
        (name = "policies", description = "Policy registry"),
        (name = "projects", description = "Project listing"),
        (name = "publish", description = "Publish, promote and deprecate artifacts"),
    )
)]
struct ApiDoc;

/// The router for the deployed binaries: every request needs an authenticated user.
pub fn create_router() -> Router {
    create_router_with_auth(AuthMode::STRICT)
}

/// The router, with `auth` deciding how requests without a user are treated.
pub fn create_router_with_auth(auth: AuthMode) -> Router {
    // Configure CORS to allow requests from any origin
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers(Any)
        .expose_headers([
            HeaderName::from_static("x-next-token"),
            HeaderName::from_static("x-partial-failures"),
        ])
        .allow_credentials(false);

    // Routes that require project-level authorization
    let protected_routes = Router::new()
        .route(
            "/api/v1/deployment/{project}/{region}/{*rest}",
            get(describe_deployment),
        )
        // Multi-project deployments list supported via comma-separated project param
        .route(
            "/api/v1/deployments/{project}/{region}",
            get(get_deployments),
        )
        .route(
            "/api/v1/deployments/module/{project}/{region}/{module}",
            get(get_deployments_for_module),
        )
        .route(
            "/api/v1/deployments/history/{project}/{region}",
            get(get_deployments_history),
        )
        // Specific endpoint for deployment plan status by job_id
        .route(
            "/api/v1/plan/{project}/{region}/{*rest}",
            get(describe_plan_deployment),
        )
        .route("/api/v1/logs/{project}/{region}/{job_id}", get(read_logs))
        .route("/api/v1/events/{project}/{region}/{*rest}", get(get_events))
        .route(
            "/api/v1/change_records/{project}/{region}/{*rest}",
            get(get_change_records),
        )
        .route(
            "/api/v1/change_record/{project}/{region}/{*rest}",
            get(get_change_record),
        )
        .route(
            "/api/v1/change_record_graph/{project}/{region}/{*rest}",
            get(get_change_record_graph),
        )
        .route(
            "/api/v1/deployment_graph/{project}/{region}/{*rest}",
            get(get_deployment_graph),
        )
        .route(
            "/api/v1/cost/{project}/{region}/{*rest}",
            get(get_deployment_cost),
        )
        // Every deployment's cost in one account, for the deployments list.
        .route("/api/v1/costs/{project}/{region}", get(get_account_costs))
        // The cost allocation tag keys with cost in an account, to group and filter by.
        .route(
            "/api/v1/cost_tags/{project}/{region}",
            get(get_cost_tag_keys),
        )
        // Per resource, from Cost Explorer's resource-level data (last 14 days).
        .route(
            "/api/v1/cost_resources/{project}/{region}",
            get(get_resource_costs),
        )
        // Provider download route - returns base64 content (requires auth)
        .route("/api/v1/provider/download", post(download_provider))
        // Plan/Apply/Destroy operations
        .route("/api/v1/apply", post(apply_deployment_from_body))
        .route("/api/v1/plan", post(plan_deployment_from_body))
        .route("/api/v1/destroy", post(destroy_deployment_from_body))
        .route("/api/v1/reapply", post(reapply_deployment_from_body))
        // Job status route - use wildcard to handle ARNs with slashes
        .route(
            "/api/v1/job_status/{project}/{region}/{*rest}",
            get(get_job_status_http),
        )
        .layer(middleware::from_fn(auth_middleware));

    // Open routes / Global lookups
    let open_routes = Router::new()
        // Authentication / Token bridge route (generic OIDC)
        .route("/api/v1/auth/token", post(handle_auth_token))
        // CI workload login (token exchange). Unauthenticated at the gateway:
        // the subject token in the body is the credential and is verified by
        // the handler against AUTH_EXCHANGE_TRUSTED_ISSUERS.
        .route("/api/v1/auth/exchange", post(handle_auth_exchange))
        // Caller info (JWT route). Not behind auth_middleware: it has no
        // {project}, and the handler identifies the caller from the verified
        // claims.
        .route("/api/v1/auth/access", get(crate::access::handle_access))
        // Meta endpoint for region discovery
        // MUST be unauthenticated to allow clients to discover region via Latency Based Routing
        // before they can sign requests with the correct region.
        .route("/api/v1/meta", get(get_meta_info))
        .route("/api/v1/modules", get(get_modules))
        // Scoped by the caller's token instead of by a project in the path, so it sits
        // with the other token-scoped lookups rather than behind auth_middleware, which
        // authorizes a {project} path segment this route does not have.
        .route(
            "/api/v1/deployments/module/{region}/{module}",
            get(get_deployments_for_module_globally),
        )
        // Token-scoped like the route above. Under /fleet rather than /deployments so it
        // cannot be mistaken for /deployments/{project}/{region}.
        .route(
            "/api/v1/fleet/deployments/{region}",
            get(get_fleet_deployments),
        )
        .route("/api/v1/projects", get(get_projects))
        .route("/api/v1/stacks", get(get_stacks))
        .route("/api/v1/providers", get(get_providers))
        .route(
            "/api/v1/module/{track}/{module_name}/{module_version}",
            get(get_module_version),
        )
        .route(
            "/api/v1/module/{track}/{module_name}/{module_version}/download",
            get(get_module_download_url),
        )
        .route(
            "/api/v1/stack/{track}/{stack_name}/{stack_version}",
            get(get_stack_version),
        )
        .route(
            "/api/v1/stack/{track}/{stack_name}/{stack_version}/download",
            get(get_stack_download_url),
        )
        .route(
            "/api/v1/modules/versions/{track}/{module}",
            get(get_all_versions_for_module),
        )
        .route(
            "/api/v1/stacks/versions/{track}/{stack}",
            get(get_all_versions_for_stack),
        )
        .route(
            "/api/v1/provider/{track}/{provider}/{version}",
            get(get_provider_version),
        )
        .route(
            "/api/v1/provider/{track}/{provider}/{version}/download",
            get(get_provider_download_url),
        )
        // Policy routes
        .route("/api/v1/policies/{environment}", get(get_policies))
        .route(
            "/api/v1/policy/{environment}/{policy_name}/{policy_version}",
            get(get_policy_version),
        );

    // Routes that require publish permission.
    let publish_protected_routes = Router::new()
        // Module deprecation route
        .route(
            "/api/v1/module/{track}/{module}/{version}/deprecate",
            put(deprecate_module),
        )
        // Stack deprecation route
        .route(
            "/api/v1/stack/{track}/{stack}/{version}/deprecate",
            put(deprecate_stack),
        )
        // Module publish route - accepts pre-built modules
        .route("/api/v1/module/publish", post(publish_module))
        // Stack publish route - accepts pre-built stacks (same format as modules)
        .route("/api/v1/stack/publish", post(publish_stack))
        // Promote routes - copy an existing version to another track
        .route("/api/v1/module/promote", post(promote_module))
        .route("/api/v1/stack/promote", post(promote_stack))
        // Provider publish route - accepts pre-built providers
        .route("/api/v1/provider/publish", post(publish_provider))
        // Policy publish route - accepts pre-built policies
        .route("/api/v1/policy/publish", post(publish_policy));

    let app = open_routes
        .merge(protected_routes)
        .merge(publish_protected_routes);

    // Serve interactive API docs at /swagger-ui (when built with `swagger`).
    #[cfg(feature = "swagger")]
    let app =
        app.merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()));

    app
        // Scope check per route. Added with Router::layer, after every merge, so
        // it covers all routes and sees the MatchedPath of the route axum chose.
        .layer(middleware::from_fn(crate::route_scopes::scope_middleware))
        // Add CORS layer
        .layer(cors)
        // Outermost, so every route and middleware sees it. Request extensions
        // can't be set by the client.
        .layer(Extension(auth))
    // NOTE: CompressionLayer removed because API Gateway v2 HTTP API strips the
    // Content-Encoding header, causing clients to receive compressed data without
    // knowing it's compressed. Use CloudFront for compression instead.
}

// Handler implementations

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/plan/{project}/{region}/{rest}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2/job_id")
    ),
    responses((status = 200, description = "Plan deployment status"))
))]
async fn describe_plan_deployment(
    Path((project, region, rest)): Path<(String, String, String)>,
) -> impl IntoResponse {
    // Expected format: environment1/environment2/deployment1/deployment2/job_id
    // But since environment/deployment can contain slashes, we need to be careful
    // However, in api_infra logic it passes: deployment_id, environment, job_id
    // The previous http_describe_deployment expected env/dep
    // Let's adopt a convention: /api/v1/plan/{project}/{region}/{env}/{dep}/{job_id}
    // But env and dep can have slashes.

    // Safer to split by slash and take last segment as job_id
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() < 3 {
        // minimal: env/dep/job_id (Assuming env and dep are at least 1 segment)
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected .../environment/deployment/job_id, got {}", rest)
            })),
        )
            .into_response();
    }

    let job_id = parts.last().unwrap().to_string();

    // The rest before job_id is env+deployment.
    // We kow from describe_deployment:
    // environment = parts[0]/parts[1]
    // deployment_id = parts[2]/parts[3]
    // And here we add job_id as parts[4]

    // Let's assume the standard 2-segment structure if possible, but match what describe_deployment does
    if parts.len() != 5 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 5 segments (env1/env2/dep1/dep2/job_id), got {}", parts.len())
            })),
        )
            .into_response();
    }

    let environment = format!("{}/{}", parts[0], parts[1]);
    let deployment_id = format!("{}/{}", parts[2], parts[3]);

    handle_result(
        handlers::describe_plan_deployment(&json!({
            "project": project,
            "region": region,
            "environment": environment,
            "deployment_id": deployment_id,
            "job_id": job_id
        }))
        .await,
    )
    .await
    .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/deployment/{project}/{region}/{rest}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2")
    ),
    responses((status = 200, description = "Deployment description"))
))]
async fn describe_deployment(
    Path((project, region, rest)): Path<(String, String, String)>,
) -> impl IntoResponse {
    // Middleware handles auth check

    // Parse the rest parameter to extract environment and deployment_id
    // Expected format: environment1/environment2/deployment1/deployment2
    let parts: Vec<&str> = rest.split('/').collect();

    if parts.len() != 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 4 segments (env1/env2/dep1/dep2), got {}", parts.len())
            })),
        )
            .into_response();
    }

    let environment = format!("{}/{}", parts[0], parts[1]);
    let deployment_id = format!("{}/{}", parts[2], parts[3]);

    handle_result(
        handlers::describe_deployment(&json!({
            "project": project,
            "region": region,
            "environment": environment,
            "deployment_id": deployment_id
        }))
        .await,
    )
    .await
    .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/deployments/{project}/{region}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID (comma-separated for multiple)"),
        ("region" = String, Path, description = "Region"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "List of deployments"))
))]
async fn get_deployments(
    Path((project, region)): Path<(String, String)>,
    Query(query): Query<PaginationQuery>,
) -> impl IntoResponse {
    let project_list: Vec<&str> = project
        .split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    let mut payload = json!({
        "region": region
    });

    // Support comma-separated projects in the path
    if project_list.len() > 1 {
        payload["projects"] = json!(project_list);
    } else {
        payload["project"] = json!(project);
    }

    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }

    handle_result(handlers::get_deployments(&payload).await)
        .await
        .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/deployments/module/{project}/{region}/{module}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID (comma-separated for multiple)"),
        ("region" = String, Path, description = "Region"),
        ("module" = String, Path, description = "Module name"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "Deployments using the module"))
))]
async fn get_deployments_for_module(
    Path((project, region, module)): Path<(String, String, String)>,
    Query(query): Query<PaginationQuery>,
) -> impl IntoResponse {
    let mut payload = json!({
        "region": region,
        "module": module
    });

    let project_list: Vec<&str> = project.split(',').collect();
    if project_list.len() > 1 {
        payload["projects"] = json!(project_list);
    } else {
        payload["project"] = json!(project);
    }

    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }

    handle_result(handlers::get_deployments_for_module(&payload).await)
        .await
        .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/deployments/module/{region}/{module}",
    tag = "deployments",
    params(
        ("region" = String, Path, description = "Region"),
        ("module" = String, Path, description = "Module or stack name"),
        ("include_deleted" = Option<bool>, Query, description = "Include deleted deployments"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses(
        (status = 200, description = "Deployment summaries using the module, in every project the caller may see"),
        (status = 401, description = "No authenticated user context")
    )
))]
/// Deployments of a module in every project the caller may see.
///
/// Unlike `/api/v1/deployments/module/{project}/{region}/{module}` this takes no project
/// list: the projects come from the caller's token and the lookup is a single query, so
/// it stays one request no matter how many accounts the caller can reach.
///
/// Items are summaries — the large per-deployment fields are left out, since one response
/// here can cover every project — and each page is filtered after being read, so an empty
/// page does not mean the end of the results. Follow `x-next-token` until it is absent.
async fn get_deployments_for_module_globally(
    mode: AuthMode,
    headers: HeaderMap,
    Path((region, module)): Path<(String, String)>,
    Query(query): Query<GlobalModuleDeploymentsQuery>,
) -> impl IntoResponse {
    let mut payload = json!({
        "region": region,
        "module": module
    });

    if let Some(response) = apply_project_scope(mode, &headers, &mut payload) {
        return response;
    }

    if let Some(include_deleted) = query.include_deleted {
        payload["include_deleted"] = json!(include_deleted);
    }
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }

    handle_result(handlers::get_deployments_for_module_globally(&payload).await)
        .await
        .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/fleet/deployments/{region}",
    tag = "deployments",
    params(
        ("region" = String, Path, description = "Region"),
        ("include_deleted" = Option<bool>, Query, description = "Include deleted deployments"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses(
        (status = 200, description = "Deployment summaries in the region, in every project the caller may see"),
        (status = 401, description = "No authenticated user context")
    )
))]
/// Every deployment in a region, in every project the caller may see.
///
/// One query covers every module and every account. Items are the same summaries as the
/// module route, filtered after being read, so an empty page does not mean the end of
/// the results. Follow `x-next-token` until it is absent.
async fn get_fleet_deployments(
    mode: AuthMode,
    headers: HeaderMap,
    Path(region): Path<String>,
    Query(query): Query<GlobalModuleDeploymentsQuery>,
) -> impl IntoResponse {
    let mut payload = json!({ "region": region });

    if let Some(response) = apply_project_scope(mode, &headers, &mut payload) {
        return response;
    }

    if let Some(include_deleted) = query.include_deleted {
        payload["include_deleted"] = json!(include_deleted);
    }
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }

    handle_result(handlers::get_fleet_deployments(&payload).await)
        .await
        .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/deployments/history/{project}/{region}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("type" = String, Query, description = "\"plans\" or \"deleted\" (required)"),
        ("environment" = Option<String>, Query, description = "Environment filter"),
        ("deployment_ids" = Option<String>, Query, description = "Comma-separated deployment ids to look up (at most 100)"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "Deployment history"))
))]
async fn get_deployments_history(
    Path((project, region)): Path<(String, String)>,
    Query(query): Query<DeploymentHistoryQuery>,
) -> impl IntoResponse {
    let mut payload = json!({
        "project": project,
        "region": region
    });

    if let Some(environment) = query.environment {
        payload["environment"] = json!(environment);
    }

    payload["type"] = json!(query.r#type);

    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    if let Some(deployment_ids) = query.deployment_ids {
        payload["deployment_ids"] = json!(deployment_ids);
    }

    handle_result(handlers::get_deployment_history(&payload).await)
        .await
        .into_response()
}

#[derive(Deserialize)]
struct PaginationQuery {
    limit: Option<i64>,
    next_token: Option<String>,
}

#[derive(Deserialize)]
struct DeploymentHistoryQuery {
    limit: Option<i64>,
    next_token: Option<String>,
    environment: Option<String>,
    r#type: String, // "plans" or "deleted" (required)
    /// Comma-separated deployment ids to look up, at most 100.
    deployment_ids: Option<String>,
}

#[derive(Deserialize)]
struct ModulePaginationQuery {
    limit: Option<i64>,
    next_token: Option<String>,
    #[serde(default)]
    include_deprecated: Option<bool>,
    #[serde(default)]
    include_dev000: Option<bool>,
}

#[derive(Deserialize)]
struct GlobalModuleDeploymentsQuery {
    limit: Option<i64>,
    next_token: Option<String>,
    #[serde(default)]
    include_deleted: Option<bool>,
}

#[derive(Deserialize)]
struct EventPaginationQuery {
    limit: Option<i64>,
    next_token: Option<String>,
    event_type: Option<String>,
}

#[derive(Deserialize)]
struct ChangeRecordPaginationQuery {
    limit: Option<i64>,
    next_token: Option<String>,
    change_type: String,
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/logs/{project}/{region}/{job_id}",
    tag = "jobs",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("job_id" = String, Path, description = "Job ID"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "Job logs"))
))]
async fn read_logs(
    Path((project, region, job_id)): Path<(String, String, String)>,
    Query(query): Query<PaginationQuery>,
) -> impl IntoResponse {
    let mut data = json!({
        "project_id": project,
        "region": region,
        "job_id": job_id
    });

    if let Some(limit) = query.limit {
        data["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        data["next_token"] = json!(next_token);
    }

    handle_result(
        handlers::read_logs(&json!({
            "data": data
        }))
        .await,
    )
    .await
    .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/events/{project}/{region}/{rest}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2"),
        ("event_type" = Option<String>, Query, description = "Event type filter"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "Deployment events"))
))]
async fn get_events(
    Path((project, region, rest)): Path<(String, String, String)>,
    Query(query): Query<EventPaginationQuery>,
) -> impl IntoResponse {
    // Parse the rest parameter to extract environment and deployment_id
    // Expected format: environment1/environment2/deployment1/deployment2
    let parts: Vec<&str> = rest.split('/').collect();

    log::info!(
        "get_events: rest='{}', parts={:?}, len={}",
        rest,
        parts,
        parts.len()
    );

    if parts.len() != 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 4 segments (env1/env2/dep1/dep2), got {}", parts.len())
            })),
        )
            .into_response();
    }

    let environment = format!("{}/{}", parts[0], parts[1]);
    let deployment_id = format!("{}/{}", parts[2], parts[3]);

    log::info!(
        "get_events: environment='{}', deployment_id='{}'",
        environment,
        deployment_id
    );

    let mut payload = json!({
        "project": project,
        "region": region,
        "environment": environment,
        "deployment_id": deployment_id
    });

    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    if let Some(event_type) = query.event_type {
        payload["event_type"] = json!(event_type);
    }

    handle_result(handlers::get_events(&payload).await)
        .await
        .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/change_records/{project}/{region}/{rest}",
    tag = "change_records",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2"),
        ("change_type" = String, Query, description = "Change type (required)"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "Change records"))
))]
async fn get_change_records(
    Path((project, region, rest)): Path<(String, String, String)>,
    Query(query): Query<ChangeRecordPaginationQuery>,
) -> impl IntoResponse {
    // Expected format: environment1/environment2/deployment1/deployment2
    let parts: Vec<&str> = rest.split('/').collect();

    if parts.len() != 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 4 segments (env1/env2/dep1/dep2), got {}", parts.len())
            })),
        )
            .into_response();
    }

    let environment = format!("{}/{}", parts[0], parts[1]);
    let deployment_id = format!("{}/{}", parts[2], parts[3]);

    let mut payload = json!({
        "project": project,
        "region": region,
        "environment": environment,
        "deployment_id": deployment_id,
        "change_type": query.change_type
    });

    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }

    handle_result(handlers::get_change_records(&payload).await)
        .await
        .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/change_record/{project}/{region}/{rest}",
    tag = "change_records",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2/job_id/change_type")
    ),
    responses((status = 200, description = "Change record"))
))]
async fn get_change_record(
    Path((project, region, rest)): Path<(String, String, String)>,
) -> impl IntoResponse {
    // Parse the rest parameter to extract environment, deployment_id, job_id, and change_type
    // Expected format: environment1/environment2/deployment1/deployment2/job_id/change_type
    let parts: Vec<&str> = rest.split('/').collect();

    if parts.len() != 6 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 6 segments (env1/env2/dep1/dep2/job_id/change_type), got {}", parts.len())
            })),
        )
            .into_response();
    }

    let environment = format!("{}/{}", parts[0], parts[1]);
    let deployment_id = format!("{}/{}", parts[2], parts[3]);
    let job_id = parts[4].to_string();
    let change_type = parts[5].to_string();

    handle_result(
        handlers::get_change_record(&json!({
            "project": project,
            "region": region,
            "environment": environment,
            "deployment_id": deployment_id,
            "job_id": job_id,
            "change_type": change_type
        }))
        .await,
    )
    .await
    .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/change_record_graph/{project}/{region}/{rest}",
    tag = "change_records",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2/job_id/change_type")
    ),
    responses((status = 200, description = "Change record graph"))
))]
async fn get_change_record_graph(
    Path((project, region, rest)): Path<(String, String, String)>,
) -> impl IntoResponse {
    // Parse the rest parameter to extract environment, deployment_id, job_id, and change_type
    // Expected format: environment1/environment2/deployment1/deployment2/job_id/change_type
    let parts: Vec<&str> = rest.split('/').collect();

    if parts.len() != 6 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 6 segments (env1/env2/dep1/dep2/job_id/change_type), got {}", parts.len())
            })),
        )
            .into_response();
    }

    let environment = format!("{}/{}", parts[0], parts[1]);
    let deployment_id = format!("{}/{}", parts[2], parts[3]);
    let job_id = parts[4].to_string();
    let change_type = parts[5].to_string();

    let result = handlers::get_change_record_graph(&json!({
        "project": project,
        "region": region,
        "environment": environment,
        "deployment_id": deployment_id,
        "job_id": job_id,
        "change_type": change_type
    }))
    .await;

    match result {
        Ok(response) => response,
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": format!("{}", e)
            })),
        )
            .into_response(),
    }
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/deployment_graph/{project}/{region}/{rest}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2")
    ),
    responses((status = 200, description = "Deployment dependency graph"))
))]
async fn get_deployment_graph(
    Path((project, region, rest)): Path<(String, String, String)>,
    Query(params): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    // Parse the rest parameter to extract environment, deployment_id
    // Expected format: environment1/environment2/deployment1/deployment2
    let parts: Vec<&str> = rest.split('/').collect();

    if parts.len() != 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 4 segments (env1/env2/dep1/dep2), got {}", parts.len())
            })),
        )
            .into_response();
    }

    let environment = format!("{}/{}", parts[0], parts[1]);
    let deployment_id = format!("{}/{}", parts[2], parts[3]);

    let mut payload = json!({
        "project": project,
        "region": region,
        "environment": environment,
        "deployment_id": deployment_id
    });

    // Merge query params into payload
    if let Some(obj) = payload.as_object_mut() {
        for (k, v) in params {
            obj.insert(k, Value::String(v));
        }
    }

    let result = handlers::get_deployment_graph(&payload).await;

    match result {
        Ok(response) => response,
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": format!("{}", e)
            })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct CostQuery {
    granularity: Option<String>,
    periods: Option<String>,
    start: Option<String>,
    end: Option<String>,
    group_by: Option<String>,
    metric: Option<String>,
}

#[derive(Deserialize)]
struct AccountCostQuery {
    granularity: Option<String>,
    periods: Option<String>,
    start: Option<String>,
    end: Option<String>,
    metric: Option<String>,
    group_by: Option<String>,
    series: Option<String>,
    deployment_ids: Option<String>,
    services: Option<String>,
    regions: Option<String>,
    tag_filters: Option<String>,
    modules: Option<String>,
}

/// Lets a browser reuse a cost answer as long as the API would: Cost Explorer only refreshes a
/// few times a day, and each question asked of it is billed. `private`, since the answer depends
/// on who asks, so a shared cache such as CloudFront must not keep it.
fn cost_response(mut response: axum::response::Response) -> axum::response::Response {
    if response.status().is_success() {
        let header = format!(
            "private, max-age={}",
            env_aws_direct::COST_CACHE_TTL.as_secs()
        );
        if let Ok(value) = axum::http::HeaderValue::from_str(&header) {
            response
                .headers_mut()
                .insert(axum::http::header::CACHE_CONTROL, value);
        }
    }
    response
}

/// The middleware authorizes every project in a comma-separated list, but costs are read in one
/// account per request, so a list is answered with this.
fn several_projects_rejection(project: &str) -> Option<axum::response::Response> {
    project.contains(',').then(|| {
        (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Costs are read for one project per request" })),
        )
            .into_response()
    })
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/costs/{project}/{region}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID (one account per request)"),
        ("region" = String, Path, description = "Region the request is made from; the costs cover the whole account"),
        ("granularity" = Option<String>, Query, description = "MONTHLY, DAILY (default) or HOURLY"),
        ("periods" = Option<String>, Query, description = "Periods back from the current one when start is not set (default 6 months, 30 days or 24 hours)"),
        ("start" = Option<String>, Query, description = "Inclusive start, YYYY-MM-DD or RFC 3339"),
        ("end" = Option<String>, Query, description = "Exclusive end, YYYY-MM-DD or RFC 3339 (default: end of the current period)"),
        ("metric" = Option<String>, Query, description = "AmortizedCost (default), UnblendedCost, BlendedCost, NetAmortizedCost or NetUnblendedCost"),
        ("group_by" = Option<String>, Query, description = "One Cost Explorer dimension (SERVICE, REGION, USAGE_TYPE, ...) or tag:<key> to break each deployment's cost down by"),
        ("series" = Option<String>, Query, description = "false for totals only: the range is read in as few periods as possible"),
        ("deployment_ids" = Option<String>, Query, description = "Comma-separated deployment ids to narrow to"),
        ("services" = Option<String>, Query, description = "Comma-separated SERVICE values to narrow to"),
        ("regions" = Option<String>, Query, description = "Comma-separated REGION values to narrow to"),
        ("tag_filters" = Option<String>, Query, description = "JSON object of cost allocation tag key to values to narrow to, e.g. {\"team\":[\"platform\"]}"),
        ("modules" = Option<String>, Query, description = "Comma-separated modules to narrow to, matched against the first segment of the deployment id; keeps destroyed deployments too")
    ),
    responses((status = 200, description = "Cost per deployment (and dimension value) in the account, from resources tagged INFRAWEAVE_DEPLOYMENT_ID; untagged resources are left out"))
))]
async fn get_account_costs(
    Path((project, region)): Path<(String, String)>,
    Query(query): Query<AccountCostQuery>,
) -> impl IntoResponse {
    if let Some(rejection) = several_projects_rejection(&project) {
        return rejection;
    }

    let payload = json!({
        "project": project,
        "region": region,
        "granularity": query.granularity,
        "periods": query.periods,
        "start": query.start,
        "end": query.end,
        "metric": query.metric,
        "group_by": query.group_by,
        "series": query.series,
        "deployment_ids": query.deployment_ids,
        "services": query.services,
        "regions": query.regions,
        "tag_filters": query.tag_filters,
        "modules": query.modules,
    });

    cost_response(
        handle_result(handlers::get_account_costs(&payload).await)
            .await
            .into_response(),
    )
}

#[derive(Deserialize)]
struct CostTagKeysQuery {
    days: Option<String>,
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/cost_tags/{project}/{region}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID (one account per request)"),
        ("region" = String, Path, description = "Region the request is made from; the tags cover the whole account"),
        ("days" = Option<String>, Query, description = "Days back, including today, to look for tags with cost (default 90)")
    ),
    responses((status = 200, description = "Cost allocation tag keys with cost in the account (`tag_keys`); values are not listed"))
))]
async fn get_cost_tag_keys(
    Path((project, region)): Path<(String, String)>,
    Query(query): Query<CostTagKeysQuery>,
) -> impl IntoResponse {
    if let Some(rejection) = several_projects_rejection(&project) {
        return rejection;
    }

    let payload = json!({ "project": project, "region": region, "days": query.days });

    cost_response(
        handle_result(handlers::get_cost_tag_keys(&payload).await)
            .await
            .into_response(),
    )
}

#[derive(Deserialize)]
struct ResourceCostQuery {
    days: Option<String>,
    metric: Option<String>,
    deployment_ids: Option<String>,
    services: Option<String>,
    regions: Option<String>,
    tag_filters: Option<String>,
    modules: Option<String>,
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/cost_resources/{project}/{region}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID (one account per request)"),
        ("region" = String, Path, description = "Region the request is made from; the costs cover the whole account"),
        ("days" = Option<String>, Query, description = "Days back, including today: 1 to 14 (default 14)"),
        ("metric" = Option<String>, Query, description = "AmortizedCost (default), UnblendedCost, BlendedCost, NetAmortizedCost or NetUnblendedCost"),
        ("deployment_ids" = Option<String>, Query, description = "Comma-separated deployment ids to narrow to"),
        ("services" = Option<String>, Query, description = "Comma-separated SERVICE values to narrow to"),
        ("regions" = Option<String>, Query, description = "Comma-separated REGION values to narrow to"),
        ("tag_filters" = Option<String>, Query, description = "JSON object of cost allocation tag key to values to narrow to, e.g. {\"team\":[\"platform\"]}"),
        ("modules" = Option<String>, Query, description = "Comma-separated modules to narrow to, matched against the first segment of the deployment id; keeps destroyed deployments too")
    ),
    responses((status = 200, description = "Cost per resource of the tagged deployments; needs resource-level data enabled in Cost Explorer, and deployment_ids or services set"))
))]
async fn get_resource_costs(
    Path((project, region)): Path<(String, String)>,
    Query(query): Query<ResourceCostQuery>,
) -> impl IntoResponse {
    if let Some(rejection) = several_projects_rejection(&project) {
        return rejection;
    }

    let payload = json!({
        "project": project,
        "region": region,
        "days": query.days,
        "metric": query.metric,
        "deployment_ids": query.deployment_ids,
        "services": query.services,
        "regions": query.regions,
        "tag_filters": query.tag_filters,
        "modules": query.modules,
    });

    cost_response(
        handle_result(handlers::get_resource_costs(&payload).await)
            .await
            .into_response(),
    )
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/cost/{project}/{region}/{rest}",
    tag = "deployments",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "env1/env2/dep1/dep2"),
        ("granularity" = Option<String>, Query, description = "MONTHLY, DAILY (default) or HOURLY"),
        ("periods" = Option<String>, Query, description = "Periods back from the current one when start is not set (default 6 months, 30 days or 24 hours)"),
        ("start" = Option<String>, Query, description = "Inclusive start, YYYY-MM-DD or RFC 3339"),
        ("end" = Option<String>, Query, description = "Exclusive end, YYYY-MM-DD or RFC 3339 (default: end of the current period)"),
        ("group_by" = Option<String>, Query, description = "Comma-separated Cost Explorer dimensions, at most two (default SERVICE; empty for totals only)"),
        ("metric" = Option<String>, Query, description = "AmortizedCost (default), UnblendedCost, BlendedCost, NetAmortizedCost or NetUnblendedCost")
    ),
    responses((status = 200, description = "Deployment cost per period and dimension, from resources tagged INFRAWEAVE_DEPLOYMENT_ID"))
))]
async fn get_deployment_cost(
    Path((project, region, rest)): Path<(String, String, String)>,
    Query(query): Query<CostQuery>,
) -> impl IntoResponse {
    // Expected format: environment1/environment2/deployment1/deployment2
    let parts: Vec<&str> = rest.split('/').collect();

    if parts.len() != 4 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": format!("Invalid path format. Expected exactly 4 segments (env1/env2/dep1/dep2), got {}", parts.len())
            })),
        )
            .into_response();
    }

    // An empty deployment id would match every untagged resource in the account.
    if parts.iter().any(|p| p.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "Environment and deployment id must not be empty"
            })),
        )
            .into_response();
    }

    let payload = json!({
        "project": project,
        "region": region,
        "environment": format!("{}/{}", parts[0], parts[1]),
        "deployment_id": format!("{}/{}", parts[2], parts[3]),
        "granularity": query.granularity,
        "periods": query.periods,
        "start": query.start,
        "end": query.end,
        "group_by": query.group_by,
        "metric": query.metric,
    });

    cost_response(
        handle_result(handlers::get_deployment_cost(&payload).await)
            .await
            .into_response(),
    )
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/modules",
    tag = "modules",
    params(
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token"),
        ("include_deprecated" = Option<bool>, Query, description = "Include deprecated modules"),
        ("include_dev000" = Option<bool>, Query, description = "Include dev000 modules")
    ),
    responses((status = 200, description = "List of modules"))
))]
async fn get_modules(Query(query): Query<ModulePaginationQuery>) -> impl IntoResponse {
    let mut payload = json!({});
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    if let Some(include_deprecated) = query.include_deprecated {
        payload["include_deprecated"] = json!(include_deprecated);
    }
    if let Some(include_dev000) = query.include_dev000 {
        payload["include_dev000"] = json!(include_dev000);
    }
    handle_result(handlers::get_modules(&payload).await).await
}

/// Records who is asking and which projects their token grants them.
///
/// Sets `user_id`, and `allowed_projects` when the token carries the claim. The two are
/// read together downstream: a `user_id` with no `allowed_projects` means a user with no
/// grants, whereas no `user_id` at all means unrestricted, so a handler must not treat a
/// missing list as "everything".
///
/// Shared by the endpoints that scope results by token rather than by a project in the
/// path. They have to agree — the same claim read two ways is how one endpoint ends up
/// leaking what the other hides.
///
/// Listing is a read, so this is the claim in every `AUTH_PROJECT_ACCESS` mode; the
/// access table is only read for plan and deploy.
///
/// Returns `Some(response)` when the request carries no user context, in which case that
/// response is what the caller must send: an unscoped payload would answer as if the
/// missing token granted everything.
pub(crate) fn apply_project_scope(
    mode: AuthMode,
    headers: &HeaderMap,
    payload: &mut Value,
) -> Option<axum::response::Response> {
    let user_id = match headers.get("x-auth-user").and_then(|v| v.to_str().ok()) {
        Some(uid) => uid.to_string(),
        None => match mode.scope_user() {
            Ok(user) => user,
            Err(rejection) => return Some(rejection.into_response()),
        },
    };

    payload["user_id"] = json!(user_id);

    // Lists are reads: scoped by the token's claim in every project access
    // mode, without the access table.
    //
    // Only claims the gateway verified count: this filter is the sole protection
    // for routes that read across every project, so an unverified Authorization
    // header must not be able to widen it. Without them the caller sees nothing.
    // Azure never sets the verified-claims header; EasyAuth validates the bearer
    // before the request arrives, so it keeps reading the Authorization header.
    let claims = match crate::runtime::cloud() {
        crate::CloudRuntime::Aws => crate::http_authz::extract_verified_claims(headers),
        crate::CloudRuntime::Azure => crate::http_authz::extract_jwt_claims(headers),
    };
    if let Some(claims) = claims {
        let claim_key = crate::auth_handler::allowed_projects_claim_key();
        if let Some(allowed_projects_str) = claims.get(&claim_key).and_then(|v| v.as_str()) {
            let allowed_projects: Vec<String> = allowed_projects_str
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            if !allowed_projects.is_empty() {
                log::info!(
                    "Applying {} allowed_projects from JWT claims",
                    allowed_projects.len()
                );
                payload["allowed_projects"] = json!(allowed_projects);
            }
        }
    }

    mode.adjust_project_scope(payload);

    None
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/projects",
    tag = "projects",
    params(
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "List of projects the user may access"))
))]
async fn get_projects(
    mode: AuthMode,
    headers: HeaderMap,
    Query(query): Query<PaginationQuery>,
) -> impl IntoResponse {
    let mut payload = json!({});

    if let Some(response) = apply_project_scope(mode, &headers, &mut payload) {
        return response;
    }

    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }

    handle_result(handlers::get_projects(&payload).await)
        .await
        .into_response()
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/stacks",
    tag = "stacks",
    params(
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token"),
        ("include_deprecated" = Option<bool>, Query, description = "Include deprecated stacks"),
        ("include_dev000" = Option<bool>, Query, description = "Include dev000 stacks")
    ),
    responses((status = 200, description = "List of stacks"))
))]
async fn get_stacks(Query(query): Query<ModulePaginationQuery>) -> impl IntoResponse {
    let mut payload = json!({});
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    if let Some(include_deprecated) = query.include_deprecated {
        payload["include_deprecated"] = json!(include_deprecated);
    }
    if let Some(include_dev000) = query.include_dev000 {
        payload["include_dev000"] = json!(include_dev000);
    }
    handle_result(handlers::get_stacks(&payload).await).await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/providers",
    tag = "providers",
    params(
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "List of providers"))
))]
async fn get_providers(Query(query): Query<PaginationQuery>) -> impl IntoResponse {
    let mut payload = json!({});
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    handle_result(handlers::get_providers(&payload).await).await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/policies/{environment}",
    tag = "policies",
    params(
        ("environment" = String, Path, description = "Environment"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token")
    ),
    responses((status = 200, description = "List of policies"))
))]
async fn get_policies(
    Path(environment): Path<String>,
    Query(query): Query<PaginationQuery>,
) -> impl IntoResponse {
    let mut payload = json!({
        "environment": environment
    });
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    handle_result(handlers::get_policies(&payload).await).await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/policy/{environment}/{policy_name}/{policy_version}",
    tag = "policies",
    params(
        ("environment" = String, Path, description = "Environment"),
        ("policy_name" = String, Path, description = "Policy name"),
        ("policy_version" = String, Path, description = "Policy version")
    ),
    responses((status = 200, description = "Policy version"))
))]
async fn get_policy_version(
    Path((environment, policy_name, policy_version)): Path<(String, String, String)>,
) -> impl IntoResponse {
    handle_result(
        handlers::get_policy_version(&json!({
            "environment": environment,
            "policy_name": policy_name,
            "policy_version": policy_version
        }))
        .await,
    )
    .await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/module/{track}/{module_name}/{module_version}",
    tag = "modules",
    params(
        ("track" = String, Path, description = "Track"),
        ("module_name" = String, Path, description = "Module name"),
        ("module_version" = String, Path, description = "Module version")
    ),
    responses((status = 200, description = "Module version"))
))]
async fn get_module_version(
    Path((track, module_name, module_version)): Path<(String, String, String)>,
) -> impl IntoResponse {
    handle_result(
        handlers::get_module_version(&json!({
            "track": track,
            "module_name": module_name,
            "module_version": module_version
        }))
        .await,
    )
    .await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/module/{track}/{module_name}/{module_version}/download",
    tag = "modules",
    params(
        ("track" = String, Path, description = "Track"),
        ("module_name" = String, Path, description = "Module name"),
        ("module_version" = String, Path, description = "Module version")
    ),
    responses((status = 200, description = "Module download URL"))
))]
async fn get_module_download_url(
    Path((track, module_name, module_version)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let result = handlers::get_module_download_url(&json!({
        "track": track,
        "module_name": module_name,
        "module_version": module_version
    }))
    .await;

    match result {
        Ok(response) => response,
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": format!("{}", e)
            })),
        )
            .into_response(),
    }
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/stack/{track}/{stack_name}/{stack_version}",
    tag = "stacks",
    params(
        ("track" = String, Path, description = "Track"),
        ("stack_name" = String, Path, description = "Stack name"),
        ("stack_version" = String, Path, description = "Stack version")
    ),
    responses((status = 200, description = "Stack version"))
))]
async fn get_stack_version(
    Path((track, stack_name, stack_version)): Path<(String, String, String)>,
) -> impl IntoResponse {
    handle_result(
        handlers::get_stack_version(&json!({
            "track": track,
            "stack_name": stack_name,
            "stack_version": stack_version
        }))
        .await,
    )
    .await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/stack/{track}/{stack_name}/{stack_version}/download",
    tag = "stacks",
    params(
        ("track" = String, Path, description = "Track"),
        ("stack_name" = String, Path, description = "Stack name"),
        ("stack_version" = String, Path, description = "Stack version")
    ),
    responses((status = 200, description = "Stack download URL"))
))]
async fn get_stack_download_url(
    Path((track, stack_name, stack_version)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let result = handlers::get_stack_download_url(&json!({
        "track": track,
        "stack_name": stack_name,
        "stack_version": stack_version
    }))
    .await;

    match result {
        Ok(response) => response,
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": format!("{}", e)
            })),
        )
            .into_response(),
    }
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/modules/versions/{track}/{module}",
    tag = "modules",
    params(
        ("track" = String, Path, description = "Track"),
        ("module" = String, Path, description = "Module name"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token"),
        ("include_deprecated" = Option<bool>, Query, description = "Include deprecated versions"),
        ("include_dev000" = Option<bool>, Query, description = "Include dev000 versions")
    ),
    responses((status = 200, description = "All versions for the module"))
))]
async fn get_all_versions_for_module(
    Path((track, module)): Path<(String, String)>,
    Query(query): Query<ModulePaginationQuery>,
) -> impl IntoResponse {
    let mut payload = json!({
        "track": track,
        "module": module
    });
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    if let Some(include_deprecated) = query.include_deprecated {
        payload["include_deprecated"] = json!(include_deprecated);
    }
    if let Some(include_dev000) = query.include_dev000 {
        payload["include_dev000"] = json!(include_dev000);
    }
    handle_result(handlers::get_all_versions_for_module(&payload).await).await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/stacks/versions/{track}/{stack}",
    tag = "stacks",
    params(
        ("track" = String, Path, description = "Track"),
        ("stack" = String, Path, description = "Stack name"),
        ("limit" = Option<i64>, Query, description = "Max items"),
        ("next_token" = Option<String>, Query, description = "Pagination token"),
        ("include_deprecated" = Option<bool>, Query, description = "Include deprecated versions"),
        ("include_dev000" = Option<bool>, Query, description = "Include dev000 versions")
    ),
    responses((status = 200, description = "All versions for the stack"))
))]
async fn get_all_versions_for_stack(
    Path((track, stack)): Path<(String, String)>,
    Query(query): Query<ModulePaginationQuery>,
) -> impl IntoResponse {
    let mut payload = json!({
        "track": track,
        "stack": stack
    });
    if let Some(limit) = query.limit {
        payload["limit"] = json!(limit);
    }
    if let Some(next_token) = query.next_token {
        payload["next_token"] = json!(next_token);
    }
    if let Some(include_deprecated) = query.include_deprecated {
        payload["include_deprecated"] = json!(include_deprecated);
    }
    if let Some(include_dev000) = query.include_dev000 {
        payload["include_dev000"] = json!(include_dev000);
    }
    handle_result(handlers::get_all_versions_for_stack(&payload).await).await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/provider/{track}/{provider}/{version}",
    tag = "providers",
    params(
        ("track" = String, Path, description = "Track"),
        ("provider" = String, Path, description = "Provider name"),
        ("version" = String, Path, description = "Provider version")
    ),
    responses((status = 200, description = "Provider version"))
))]
async fn get_provider_version(
    Path((track, provider, version)): Path<(String, String, String)>,
) -> impl IntoResponse {
    handle_result(
        handlers::get_provider_version(&json!({
            "track": track,
            "provider": provider,
            "version": version
        }))
        .await,
    )
    .await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/provider/{track}/{provider}/{version}/download",
    tag = "providers",
    params(
        ("track" = String, Path, description = "Track"),
        ("provider" = String, Path, description = "Provider name"),
        ("version" = String, Path, description = "Provider version")
    ),
    responses((status = 200, description = "Provider download URL"))
))]
async fn get_provider_download_url(
    Path((track, provider, version)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let result = handlers::get_provider_download_url(&json!({
        "track": track,
        "provider": provider,
        "version": version
    }))
    .await;

    match result {
        Ok(response) => response,
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": format!("{}", e)
            })),
        )
            .into_response(),
    }
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/job_status/{project}/{region}/{rest}",
    tag = "jobs",
    params(
        ("project" = String, Path, description = "Project ID"),
        ("region" = String, Path, description = "Region"),
        ("rest" = String, Path, description = "Job ID (may contain slashes, e.g. an ARN)")
    ),
    responses((status = 200, description = "Job status"))
))]
async fn get_job_status_http(
    Path((project, region, rest)): Path<(String, String, String)>,
) -> impl IntoResponse {
    let job_id = rest.trim_start_matches('/');
    log::info!("get_job_status_http called for job: {}", job_id);

    let payload = json!({
        "data": {
            "job_id": job_id,
            "project": project,
            "region": region
        }
    });

    let result = handlers::get_job_status(&payload).await;
    handle_result(result).await
}

// Token bridge handler - generates OIDC sign-in URL or exchanges code for tokens.
// Works with any OIDC-compliant identity provider (Cognito, Azure AD, Okta, Auth0, etc.).
// Requires OIDC_ISSUER_URL + OIDC_CLIENT_ID (or explicit endpoint env vars) to be configured.
#[cfg_attr(feature = "swagger", utoipa::path(
    post,
    path = "/api/v1/auth/token",
    tag = "auth",
    request_body = serde_json::Value,
    responses((status = 200, description = "OIDC sign-in URL, or exchanged/refreshed tokens"))
))]
async fn handle_auth_token(headers: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    use crate::auth_handler;

    // Check if this is a token exchange request (has authorization code)
    if let Some(code) = body.get("code").and_then(|v| v.as_str()) {
        // Token exchange flow: code -> tokens
        let redirect_uri = body
            .get("redirect_uri")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let code_verifier = body
            .get("code_verifier")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        match auth_handler::exchange_code_for_tokens(code, redirect_uri, code_verifier).await {
            Ok(token_response) => return (StatusCode::OK, Json(token_response)).into_response(),
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": format!("Failed to exchange code for tokens: {}", e)
                    })),
                )
                    .into_response();
            }
        }
    }

    // Check if this is a token refresh request
    if body.get("grant_type").and_then(|v| v.as_str()) == Some("refresh_token") {
        let refresh_token = match body.get("refresh_token").and_then(|v| v.as_str()) {
            Some(rt) => rt,
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "success": false,
                        "error": "Missing refresh_token field"
                    })),
                )
                    .into_response();
            }
        };
        match auth_handler::refresh_tokens(refresh_token).await {
            Ok(token_response) => return (StatusCode::OK, Json(token_response)).into_response(),
            Err(e) => {
                let status = if let Some(tre) = e.downcast_ref::<auth_handler::TokenRefreshError>()
                {
                    StatusCode::from_u16(tre.upstream_status)
                        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                return (
                    status,
                    Json(json!({
                        "success": false,
                        "error": format!("Failed to refresh tokens: {}", e)
                    })),
                )
                    .into_response();
            }
        }
    }

    // Sign-in URL flow: generate OIDC authorization URL
    if let Some(user) = headers.get("x-auth-user").and_then(|v| v.to_str().ok()) {
        log::info!("Generating sign-in URL for authenticated user: {}", user);
    }

    let redirect_uri = body
        .get("redirect_uri")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let code_challenge = body
        .get("code_challenge")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let code_challenge_method = body
        .get("code_challenge_method")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let prompt = body
        .get("prompt")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    match auth_handler::generate_sign_in_url(
        redirect_uri,
        code_challenge,
        code_challenge_method,
        scope,
        prompt,
    )
    .await
    {
        Ok(response) => (StatusCode::OK, Json(response)).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "error": format!("Failed to generate sign-in URL: {}", e)
            })),
        )
            .into_response(),
    }
}

// CI workload login: exchange a CI OIDC JWT (e.g. GitHub Actions) for an
// InfraWeave M2M access token. The body is parsed by the handler (not the Json
// extractor) so malformed requests get an OAuth-style error body.
#[cfg_attr(feature = "swagger", utoipa::path(
    post,
    path = "/api/v1/auth/exchange",
    tag = "auth",
    request_body(
        content = serde_json::Value,
        description = "RFC 8693 token exchange: `subject_token` (required CI OIDC JWT), optional \
                       `grant_type` (`urn:ietf:params:oauth:grant-type:token-exchange`), \
                       `subject_token_type` (`urn:ietf:params:oauth:token-type:jwt`) and \
                       space-separated `scope`"
    ),
    responses(
        (status = 200, description = "Issued access token: access_token, issued_token_type, token_type, expires_in, scope"),
        (status = 400, description = "invalid_request"),
        (status = 401, description = "invalid_token: untrusted issuer, bad signature, expired or wrong audience"),
        (status = 403, description = "access_denied: policy denied or no scopes granted"),
        (status = 502, description = "server_error: upstream (JWKS, parameter store, token endpoint) failure"),
        (status = 503, description = "temporarily_unavailable: exchange not configured")
    )
))]
async fn handle_auth_exchange(body: axum::body::Bytes) -> impl IntoResponse {
    crate::token_exchange::handle_exchange(&body).await
}

#[cfg_attr(feature = "swagger", utoipa::path(
    get,
    path = "/api/v1/meta",
    tag = "meta",
    responses((status = 200, description = "Region discovery / service metadata"))
))]
async fn get_meta_info() -> impl IntoResponse {
    // Prefer the cloud-agnostic REGION var; fall back to AWS_REGION for backwards compatibility
    let region = std::env::var("REGION")
        .or_else(|_| std::env::var("AWS_REGION"))
        .unwrap_or_else(|_| "unknown".to_string());
    let mut meta = json!({
        "region": region,
        "service": "infraweave-internal-api",
        "version": env!("CARGO_PKG_VERSION")
    });
    // Lets `infraweave login` sign in at the IdP directly, without AWS credentials.
    if let Some(oidc) = crate::auth_handler::public_client_info().await {
        meta["oidc"] = oidc;
    }
    Json(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn change_records_route_is_not_handled_as_publish_endpoint() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/change_records/111122223333/us-west-2/cli%2Fdefault/s3bucket%2Fmy-s3bucket2?limit=5&change_type=mutate")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_ne!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn deployment_action_missing_body_field_returns_bad_request() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/apply")
                    .header("x-auth-user", "test-user")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"environment":"cli/default"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    /// Without a user, the deployed router refuses to scope a cross-project list.
    #[test]
    fn project_scope_requires_a_user_when_strict() {
        let headers = axum::http::HeaderMap::new();
        let mut payload = json!({});
        let response = apply_project_scope(AuthMode::STRICT, &headers, &mut payload)
            .expect("a request without a user must be refused");
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// The scope of the cross-project lists comes only from claims the gateway verified.
    /// A bearer the client wrote itself, with a claim granting more, must not widen it.
    /// (On Azure, EasyAuth verifies the bearer before the request arrives.)
    #[cfg(feature = "aws")]
    #[test]
    fn project_scope_ignores_an_unverified_bearer() {
        crate::runtime::select_cloud(crate::CloudRuntime::Aws);
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let forged = URL_SAFE_NO_PAD.encode(
            json!({ crate::auth_handler::allowed_projects_claim_key(): "999999999999" })
                .to_string(),
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-auth-user", "someone".parse().unwrap());
        headers.insert(
            "authorization",
            format!("Bearer e30.{forged}.sig").parse().unwrap(),
        );

        let mut payload = json!({});
        assert!(apply_project_scope(AuthMode::STRICT, &headers, &mut payload).is_none());

        assert!(
            payload.get("allowed_projects").is_none(),
            "unverified claims were used: {payload}"
        );
        assert_eq!(payload["user_id"], "someone");
    }

    /// The same claim, verified by the gateway, does scope the list.
    #[test]
    fn project_scope_uses_verified_claims() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let claims = URL_SAFE_NO_PAD.encode(
            json!({ crate::auth_handler::allowed_projects_claim_key(): "111122223333, 222233334444" })
                .to_string(),
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-auth-user", "someone".parse().unwrap());
        headers.insert("x-infraweave-verified-claims", claims.parse().unwrap());

        let mut payload = json!({});
        assert!(apply_project_scope(AuthMode::STRICT, &headers, &mut payload).is_none());

        assert_eq!(
            payload["allowed_projects"],
            json!(["111122223333", "222233334444"])
        );
    }

    #[tokio::test]
    async fn prepared_deployment_command_mismatch_returns_bad_request() {
        let payload = serde_json::to_value(env_defs::ApiInfraPayload {
            command: "plan".to_string(),
            flags: vec![],
            module: "s3bucket".to_string(),
            module_version: "1.0.0".to_string(),
            module_type: "module".to_string(),
            module_track: "stable".to_string(),
            name: "bucket1".to_string(),
            environment: "cli/default".to_string(),
            deployment_id: "s3bucket/bucket1".to_string(),
            project_id: "123456789012".to_string(),
            region: "us-west-2".to_string(),
            drift_detection: env_defs::DriftDetection {
                enabled: false,
                interval: env_defs::DEFAULT_DRIFT_DETECTION_INTERVAL.to_string(),
                auto_remediate: false,
                webhooks: vec![],
            },
            next_drift_check_epoch: -1,
            annotations: json!({}),
            dependencies: vec![],
            initiated_by: env_defs::Initiator::User("test-user".to_string()),
            cpu: "256".to_string(),
            memory: "512".to_string(),
            reference: "test".to_string(),
            extra_data: env_defs::ExtraData::None,
        })
        .unwrap();

        let body = json!({
            "payload": payload,
            "variables": {}
        });

        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/apply")
                    .header("x-auth-user", "test-user")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn publish_rejects_top_level_track_mismatch() {
        let body = json!({
            "zip_base64": "AA==",
            "track": "dev",
            "version": "1.0.0-dev",
            "job_id": "job-1",
            "module": {
                "module": "s3bucket",
                "module_name": "S3Bucket",
                "track": "stable",
                "version": "1.0.0"
            }
        });

        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/module/publish")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn stack_publish_accepts_embedded_track_without_top_level_fields() {
        let body = json!({
            "zip_base64": "AA==",
            "module": {
                "module": "bucketcollection",
                "module_name": "BucketCollection",
                "track": "dev",
                "version": "1.0.0-dev"
            }
        });

        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/stack/publish")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn provider_download_requires_auth_context() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/provider/download")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"s3_key":"aws/aws-1.0.0.zip"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn cost_answers_may_be_kept_privately_and_errors_not_at_all() {
        let ok = cost_response((StatusCode::OK, Json(json!({}))).into_response());
        assert_eq!(
            ok.headers().get(axum::http::header::CACHE_CONTROL).unwrap(),
            "private, max-age=18000"
        );

        let rejected = cost_response((StatusCode::BAD_REQUEST, Json(json!({}))).into_response());
        assert!(rejected
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .is_none());
    }

    #[tokio::test]
    async fn account_costs_route_requires_auth_context() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/costs/111122223333/us-west-2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn account_costs_route_takes_one_project() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let claims = URL_SAFE_NO_PAD.encode(
            json!({ crate::auth_handler::allowed_projects_claim_key(): "111122223333,222233334444" })
                .to_string(),
        );

        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/costs/111122223333,222233334444/us-west-2")
                    .header("x-auth-user", "test-user")
                    .header("x-infraweave-verified-claims", &claims)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn resource_costs_route_requires_auth_context() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(
                        "/api/v1/cost_resources/111122223333/us-west-2?deployment_ids=s3bucket%2Fa",
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn resource_costs_route_needs_a_filter() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let claims = URL_SAFE_NO_PAD.encode(
            json!({ crate::auth_handler::allowed_projects_claim_key(): "111122223333" })
                .to_string(),
        );

        for query in ["", "?deployment_ids=%2C", "?services=x&days=30"] {
            let response = create_router()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(format!(
                            "/api/v1/cost_resources/111122223333/us-west-2{}",
                            query
                        ))
                        .header("x-auth-user", "test-user")
                        .header("x-infraweave-verified-claims", &claims)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{}", query);
        }
    }

    #[tokio::test]
    async fn cost_route_rejects_an_empty_deployment_id() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let claims = URL_SAFE_NO_PAD.encode(
            json!({ crate::auth_handler::allowed_projects_claim_key(): "111122223333" })
                .to_string(),
        );

        for path in [
            "cli%2Fdefault/%2F",
            "cli%2Fdefault/s3bucket%2F",
            "%2F/s3bucket%2Fbucket1",
        ] {
            let response = create_router()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(format!("/api/v1/cost/111122223333/us-west-2/{}", path))
                        .header("x-auth-user", "test-user")
                        .header("x-infraweave-verified-claims", &claims)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{}", path);
        }
    }

    #[tokio::test]
    async fn cost_route_requires_auth_context() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/cost/111122223333/us-west-2/cli%2Fdefault/s3bucket%2Fbucket1?granularity=DAILY")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn project_routes_require_auth_context_before_project_check() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/deployments/111122223333/us-west-2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn policy_publish_route_requires_publish_auth_context() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/policy/publish")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"zip_base64":"AA==","policy":{"policy":"guardrail","environment":"default"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// The token is the only thing scoping this route, so a request without one has to
    /// be refused rather than treated as unscoped.
    #[tokio::test]
    async fn global_module_deployments_require_auth_context() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/deployments/module/us-west-2/s3bucket")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// Same rule as the module route: the token is the only scope, so no token, no rows.
    #[tokio::test]
    async fn fleet_deployments_require_auth_context() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/fleet/deployments/us-west-2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// The token-scoped route shares its prefix with the per-project one, so this pins
    /// down that a project-scoped request still reaches the fan-out handler.
    #[tokio::test]
    async fn project_scoped_module_deployments_route_still_matches() {
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/v1/deployments/module/111111111111/us-west-2/s3bucket")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_ne!(response.status(), StatusCode::NOT_FOUND);
        assert_ne!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[cfg(feature = "swagger")]
    #[tokio::test]
    async fn swagger_ui_and_openapi_spec_are_served() {
        // OpenAPI JSON is generated and reachable.
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api-docs/openapi.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        // Swagger UI is mounted.
        let response = create_router()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri("/swagger-ui/")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    async fn bridge_request(method: Method, uri: &str, scope: &str) -> StatusCode {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let claims = URL_SAFE_NO_PAD.encode(
            json!({
                "token_use": "access",
                "client_id": "bridge-client-id",
                "scope": scope,
                "infraweave:principal": "github:example-org/repo",
                crate::auth_handler::allowed_projects_claim_key(): "111111111111",
            })
            .to_string(),
        );
        create_router()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header("x-auth-user", "github:example-org/repo")
                    .header("x-infraweave-verified-claims", &claims)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    /// The scope layer is wired on the whole router and sees the matched route.
    // ENV_LOCK serializes the env vars the scope check reads; the test runs on
    // a current-thread runtime, so holding it across the awaits cannot deadlock.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn bridge_tokens_are_scope_checked_on_every_route_group() {
        let _guard = crate::auth_handler::tests::ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::env::set_var("M2M_CLIENT_ID", "bridge-client-id");
        std::env::remove_var("AUTH_SCOPE_ENFORCEMENT");

        let plan_only = "iw/read iw/plan";
        for uri in ["/api/v1/apply", "/api/v1/destroy", "/api/v1/reapply"] {
            assert_eq!(
                bridge_request(Method::POST, uri, plan_only).await,
                StatusCode::FORBIDDEN,
                "{} must need deploy",
                uri
            );
        }
        assert_eq!(
            bridge_request(Method::POST, "/api/v1/module/publish", plan_only).await,
            StatusCode::FORBIDDEN
        );
        // Publishing to dev does not let a token release.
        let publish_only = "iw/read iw/module:publish iw/stack:publish";
        for uri in ["/api/v1/module/promote", "/api/v1/stack/promote"] {
            assert_eq!(
                bridge_request(Method::POST, uri, publish_only).await,
                StatusCode::FORBIDDEN,
                "{} must need promote",
                uri
            );
        }
        assert_eq!(
            bridge_request(
                Method::PUT,
                "/api/v1/stack/stable/web/1.0.0/deprecate",
                publish_only
            )
            .await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            bridge_request(
                Method::PUT,
                "/api/v1/module/dev/s3bucket/0.1.0-dev/deprecate",
                plan_only
            )
            .await,
            StatusCode::FORBIDDEN
        );
        // Past the scope check: the empty body is rejected by the handler.
        assert_eq!(
            bridge_request(Method::POST, "/api/v1/plan", plan_only).await,
            StatusCode::BAD_REQUEST
        );
        // Open (token-scoped) routes are checked too.
        assert_eq!(
            bridge_request(Method::GET, "/api/v1/projects", "iw/plan").await,
            StatusCode::FORBIDDEN
        );

        std::env::remove_var("M2M_CLIENT_ID");
    }
}
