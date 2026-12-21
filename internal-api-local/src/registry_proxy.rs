//! Read-through to a real InfraWeave registry for `infraweave local up
//! --registry-proxy`. Part of the local development server only.
//!
//! Modules, stacks and providers that are not published locally are read from
//! the real API over its HTTP routes, with the login `local up` copied into
//! INFRAWEAVE_CONFIG_DIR. Nothing is ever written to the real API.
//!
//! - Registry reads (single items, downloads): when the local answer is not a
//!   success, the same request is sent to the real API and its answer returned.
//! - Registry lists: on the last page, the real API's entries the local list
//!   does not have are appended.
//! - Deployments: the runner reads the module from local storage, so before a
//!   run starts the module or stack version is copied in (metadata and zip).

use anyhow::{anyhow, Context, Result};
use axum::{
    body::Body,
    extract::Request,
    http::{header, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use env_common::interface::GenericCloudHandler;
use env_defs::{ApiInfraPayload, CloudProvider};
use serde_json::Value;
use std::collections::HashSet;

/// Set by `infraweave local up --registry-proxy`.
const ENABLED_ENV: &str = "INFRAWEAVE_REGISTRY_PROXY";
/// Requests and module zips are small; this only bounds a forwarded body.
const MAX_BODY: usize = 64 * 1024 * 1024;

pub fn enabled() -> bool {
    std::env::var_os(ENABLED_ENV).is_some()
}

enum Route {
    /// A single item or download: fall back when the local answer fails.
    Item,
    /// A list: append what only the real registry has.
    List { versions: bool },
}

fn route(method: &Method, path: &str) -> Option<Route> {
    if method == Method::POST {
        return (path == "/api/v1/provider/download").then_some(Route::Item);
    }
    if method != Method::GET {
        return None;
    }
    match path {
        "/api/v1/modules" | "/api/v1/stacks" | "/api/v1/providers" => {
            Some(Route::List { versions: false })
        }
        _ if path.starts_with("/api/v1/modules/versions/")
            || path.starts_with("/api/v1/stacks/versions/") =>
        {
            Some(Route::List { versions: true })
        }
        _ if path.starts_with("/api/v1/module/")
            || path.starts_with("/api/v1/stack/")
            || path.starts_with("/api/v1/provider/") =>
        {
            Some(Route::Item)
        }
        _ => None,
    }
}

pub async fn middleware(request: Request, next: Next) -> Response {
    let Some(route) = enabled()
        .then(|| route(request.method(), request.uri().path()))
        .flatten()
    else {
        return next.run(request).await;
    };
    let method = request.method().to_string();
    let path_and_query = request
        .uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_default();

    // Keep the body: a POST may have to be sent on.
    let (parts, body) = request.into_parts();
    let body = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(body) => body,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let local = next
        .run(Request::from_parts(parts, Body::from(body.clone())))
        .await;

    let result = match route {
        Route::Item if local.status().is_success() => return local,
        Route::Item => forward(&method, &path_and_query, body.to_vec()).await,
        Route::List { versions } => merge_list(local, &path_and_query, versions).await,
    };
    match result {
        Ok(response) => response,
        Err(e) => {
            log::warn!("registry proxy: {} {}: {:#}", method, path_and_query, e);
            (StatusCode::BAD_GATEWAY, format!("registry proxy: {:#}", e)).into_response()
        }
    }
}

/// The real API's answer to the same request, when it has one.
async fn forward(method: &str, path_and_query: &str, body: Vec<u8>) -> Result<Response> {
    let body = (!body.is_empty()).then_some(body);
    let remote = http_client::http_forward(method, path_and_query, body).await?;
    log::info!(
        "registry proxy: {} {} -> {} from the real registry",
        method,
        path_and_query,
        remote.status
    );
    let mut response = Response::new(Body::from(remote.body));
    *response.status_mut() = StatusCode::from_u16(remote.status)?;
    if let Some(content_type) = remote.content_type {
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_str(&content_type)?);
    }
    Ok(response)
}

/// The local list page, plus on the last page the real registry's entries
/// that are not in it. Local entries win; lists are small locally, so the
/// comparison is against this page only.
async fn merge_list(local: Response, path_and_query: &str, versions: bool) -> Result<Response> {
    if !local.status().is_success() || local.headers().contains_key("x-next-token") {
        return Ok(local);
    }
    let (mut parts, body) = local.into_parts();
    let body = axum::body::to_bytes(body, MAX_BODY).await?;
    let mut items: Vec<Value> = serde_json::from_slice(&body).context("local list")?;

    let key = |item: &Value| {
        let field = |name: &str| item.get(name).and_then(Value::as_str).unwrap_or_default();
        let name = if field("module").is_empty() {
            field("name")
        } else {
            field("module")
        };
        let version = if versions { field("version") } else { "" };
        format!("{}|{}|{}", name, field("track"), version)
    };
    let known: HashSet<String> = items.iter().map(key).collect();
    let remote = remote_list(path_and_query.split('?').next().unwrap_or_default()).await?;
    let added = remote
        .into_iter()
        .filter(|item| !known.contains(&key(item)));
    let before = items.len();
    items.extend(added);
    if items.len() > before {
        log::info!(
            "registry proxy: {} entries from the real registry added to {}",
            items.len() - before,
            path_and_query
        );
    }

    parts.headers.remove(header::CONTENT_LENGTH);
    Ok(Response::from_parts(
        parts,
        Body::from(serde_json::to_vec(&items)?),
    ))
}

/// Every page of a list on the real API.
async fn remote_list(path: &str) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    let mut next_token: Option<String> = None;
    loop {
        let path_and_query = match &next_token {
            Some(token) => format!("{}?next_token={}", path, urlencoding::encode(token)),
            None => path.to_string(),
        };
        let page = http_client::http_forward("GET", &path_and_query, None).await?;
        if !(200..300).contains(&page.status) {
            return Err(anyhow!("{} answered {}", path, page.status));
        }
        let page_items: Vec<Value> = serde_json::from_slice(&page.body)?;
        items.extend(page_items);
        match page.next_token {
            Some(token) if Some(&token) != next_token.as_ref() => next_token = Some(token),
            _ => return Ok(items),
        }
    }
}

/// Copies the module or stack version a run deploys from the real registry,
/// unless it is published locally: the runner reads it from local storage.
/// Registered as internal-api's before-run hook (see `main`).
pub fn ensure_deployable_hook(
    payload: &ApiInfraPayload,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + '_>> {
    Box::pin(ensure_deployable(payload))
}

pub async fn ensure_deployable(payload: &ApiInfraPayload) -> Result<()> {
    if !enabled() {
        return Ok(());
    }
    let is_stack = payload.module_type == "stack";
    let (name, track, version) = (
        payload.module.as_str(),
        payload.module_track.as_str(),
        payload.module_version.as_str(),
    );
    let handler = GenericCloudHandler::default().await;
    let local = if is_stack {
        handler.get_stack_version(name, track, version).await?
    } else {
        handler.get_module_version(name, track, version).await?
    };
    if local.is_some() {
        return Ok(());
    }

    let kind = if is_stack { "stack" } else { "module" };
    let (module, zip) = if is_stack {
        (
            http_client::http_get_stack_version(track, name, version).await,
            http_client::http_download_stack_zip(track, name, version).await,
        )
    } else {
        (
            http_client::http_get_module_version(track, name, version).await,
            http_client::http_download_module_zip(track, name, version).await,
        )
    };
    let module = module.with_context(|| {
        format!(
            "{} {} {} is not in the real registry either",
            kind, name, version
        )
    })?;
    let zip = zip.with_context(|| format!("Failed to download {} {} {}", kind, name, version))?;

    use base64::Engine as _;
    let zip_base64 = base64::engine::general_purpose::STANDARD.encode(zip);
    // Not made the latest locally, so a later local publish keeps its place.
    env_common::logic::upload_module(&handler, &module, &zip_base64, false).await?;
    log::info!(
        "registry proxy: copied {} {} {} ({}) from the real registry",
        kind,
        name,
        version,
        track
    );
    Ok(())
}
