//! What a binary runs as: which cloud backend it talks to and how it
//! authenticates requests.
//!
//! Both are chosen when the binary starts, not by Cargo features. The `aws`
//! and `azure` features only add code, so one `cargo build` can build
//! every internal-api binary together: Cargo unifies features across the
//! binaries it builds in one invocation. Choosing behaviour with
//! `cfg(not(feature = ..))` would let one binary's features change another's.

use axum::{
    extract::FromRequestParts,
    http::{request::Parts, StatusCode},
    Json,
};
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::OnceLock;

use crate::common::CloudRuntime;

#[cfg(not(any(feature = "aws", feature = "azure")))]
compile_error!("internal-api needs at least one of the `aws` or `azure` features");

static CLOUD: OnceLock<CloudRuntime> = OnceLock::new();

/// Select the cloud backend for this process. Call it at the start of `main`,
/// before any request is handled.
///
/// Panics if `cloud` was not compiled in, or if another cloud was already selected.
pub fn select_cloud(cloud: CloudRuntime) {
    ensure_compiled(cloud);
    let selected = *CLOUD.get_or_init(|| cloud);
    assert_eq!(
        selected,
        cloud,
        "cloud backend already selected as {}",
        selected.name()
    );
}

/// The cloud backend this process uses. If no binary selected one, it is
/// detected from the environment (see [`CloudRuntime::detect`]).
pub fn cloud() -> CloudRuntime {
    *CLOUD.get_or_init(|| {
        let cloud = CloudRuntime::detect();
        ensure_compiled(cloud);
        cloud
    })
}

fn ensure_compiled(cloud: CloudRuntime) {
    let compiled = match cloud {
        CloudRuntime::Aws => cfg!(feature = "aws"),
        CloudRuntime::Azure => cfg!(feature = "azure"),
    };
    if !compiled {
        not_compiled(cloud);
    }
}

#[doc(hidden)]
pub fn not_compiled(cloud: CloudRuntime) -> ! {
    panic!(
        "the {} backend is not compiled in; build internal-api with the `{}` feature",
        cloud.name(),
        cloud.name().to_lowercase()
    )
}

/// Evaluate the arm for the selected cloud. The arm for a cloud whose feature
/// is off is removed before it is compiled, so it may name that cloud's items.
macro_rules! on_cloud {
    (aws => $aws:expr, azure => $azure:expr $(,)?) => {
        match crate::runtime::cloud() {
            #[cfg(feature = "aws")]
            crate::common::CloudRuntime::Aws => $aws,
            #[cfg(feature = "azure")]
            crate::common::CloudRuntime::Azure => $azure,
            #[allow(unreachable_patterns)]
            other => crate::runtime::not_compiled(other),
        }
    };
}

/// Evaluate `$body` with `$backend` bound to the selected cloud's
/// `DatabaseQuery` backend and `$queries` naming the crate with its query
/// builders (`env_aws_direct` or `env_azure_direct`).
macro_rules! with_backend {
    (|$backend:ident, $queries:ident| $body:expr) => {
        on_cloud!(
            aws => {
                #[allow(unused_variables)]
                let $backend = &crate::aws_handlers::AwsBackend;
                #[allow(unused_imports)]
                use env_aws_direct as $queries;
                $body
            },
            azure => {
                #[allow(unused_variables)]
                let $backend = &crate::azure_handlers::AzureBackend;
                #[allow(unused_imports)]
                use env_azure_direct as $queries;
                $body
            },
        )
    };
}

/// A step run after a deployment's access checks, right before its runner
/// starts. See [`set_before_run_hook`].
pub type BeforeRunHook = for<'a> fn(
    &'a env_defs::ApiInfraPayload,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>,
>;

static BEFORE_RUN: OnceLock<BeforeRunHook> = OnceLock::new();

/// Set the step run before every deployment's runner starts. The deployed
/// binaries set none; the local development server uses it to copy in module
/// versions from a real registry (`local up --registry-proxy`). An error
/// refuses the run.
///
/// Returns false if a hook was already set.
pub fn set_before_run_hook(hook: BeforeRunHook) -> bool {
    BEFORE_RUN.set(hook).is_ok()
}

pub(crate) async fn before_run(payload: &env_defs::ApiInfraPayload) -> anyhow::Result<()> {
    match BEFORE_RUN.get() {
        Some(hook) => hook(payload).await,
        None => Ok(()),
    }
}

/// What the router answers with when it refuses a request.
pub type AuthRejection = (StatusCode, Json<Value>);

/// The refusal for a request that carries no authenticated user.
pub fn missing_user() -> AuthRejection {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "Missing authentication user context" })),
    )
}

/// How requests without an authenticated user (no `x-auth-user`) are treated.
///
/// The default methods refuse them, which is what the deployed binaries need.
/// internal-api only implements the default ([`Strict`]); the local development
/// server provides its own policy from a separate package, so the code that lets
/// such requests through is never linked into the deployed binaries.
pub trait MissingUserPolicy: Send + Sync + 'static {
    /// A project-scoped route.
    fn project_access(&self, _project_id: &str) -> Result<(), AuthRejection> {
        Err(missing_user())
    }

    /// A route that only needs an authenticated user.
    fn authenticated_route(&self) -> Result<(), AuthRejection> {
        Err(missing_user())
    }

    /// Publishing `resource` (e.g. `module/name/track`).
    fn publish(&self, _resource: &str) -> Result<(), AuthRejection> {
        Err(missing_user())
    }

    /// The user a cross-project list is scoped to.
    fn scope_user(&self) -> Result<String, AuthRejection> {
        Err(missing_user())
    }

    /// Called after the token's claims were applied to a cross-project list's
    /// payload, with or without a user. Lets a policy add a scope of its own.
    fn adjust_project_scope(&self, _payload: &mut Value) {}
}

/// Refuses every request without an authenticated user.
pub struct Strict;

impl MissingUserPolicy for Strict {}

/// The [`MissingUserPolicy`] a router uses.
///
/// The router reads it from the request extensions, where only
/// [`crate::http_router::create_router_with_auth`] puts it; clients cannot set
/// it. Absent, it is [`Strict`].
#[derive(Clone, Copy)]
pub struct AuthMode(&'static dyn MissingUserPolicy);

impl AuthMode {
    pub const STRICT: AuthMode = AuthMode(&Strict);

    pub const fn new(policy: &'static dyn MissingUserPolicy) -> Self {
        AuthMode(policy)
    }
}

impl Default for AuthMode {
    fn default() -> Self {
        Self::STRICT
    }
}

impl std::ops::Deref for AuthMode {
    type Target = dyn MissingUserPolicy;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl<S: Send + Sync> FromRequestParts<S> for AuthMode {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<AuthMode>()
            .copied()
            .unwrap_or_default())
    }
}
