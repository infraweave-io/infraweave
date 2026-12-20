//! Project access: who may read, plan or deploy in a project (AWS account).
//!
//! Two modes, chosen by `AUTH_PROJECT_ACCESS`:
//!
//! * `claim` (default): the token's `custom:allowed_projects` claim grants a
//!   project for every action. This is [`crate::http_authz::ensure_access`],
//!   unchanged.
//! * `entitlements`: reads stay the claim check. Plan, apply, reapply and
//!   destroy must also be allowed by a Rego authz stored in the access table
//!   (`package infraweave.access`, see [`policy`]), for humans and CI tokens
//!   alike. Its input carries the human's Identity Center permission sets (the
//!   trigger's entitlements item) or the CI token's project claim and scopes.
//!   Only these requests (and `/auth/access`) read the access table.
//!
//! See [`README.md`](README.md) for the configuration and decision order.

pub(crate) mod authz;
pub(crate) mod routes;
pub(crate) mod store;

#[cfg(test)]
mod tests;

use axum::{
    http::{HeaderMap, StatusCode},
    Json,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use crate::runtime::AuthMode;
use authz::{AuthzAccessDecision, AuthzCompiled};
pub(crate) use routes::handle_access;
use store::{AccessStore, Entitlements};

/// The rejection type the route handlers already use.
pub(crate) type Rejection = (StatusCode, Json<Value>);

// ---------------------------------------------------------------------------
// Actions and the scopes they need
// ---------------------------------------------------------------------------

/// What a request does in a project. Each action needs exactly one scope,
/// both in the token (API Gateway and `route_scopes.rs`) and, in entitlements
/// mode, in the account (the access authz).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Every project-scoped GET not listed below, and the token-scoped lists.
    /// Always the claim check; the access authz is never consulted.
    Read,
    /// The sensitive reads (see `route_scopes.rs`): checked per account by
    /// the access authz.
    Graph,
    Logs,
    Changes,
    Cost,
    /// `POST /api/v1/plan`.
    Plan,
    /// `POST /api/v1/apply`.
    Apply,
    /// `POST /api/v1/reapply`.
    Reapply,
    /// `POST /api/v1/destroy`.
    Destroy,
}

impl Action {
    /// The action of a deployment command; `None` for anything else, which
    /// callers must refuse rather than guess.
    pub(crate) fn for_command(command: &str) -> Option<Action> {
        match command {
            "plan" => Some(Action::Plan),
            "apply" => Some(Action::Apply),
            "reapply" => Some(Action::Reapply),
            "destroy" => Some(Action::Destroy),
            _ => None,
        }
    }

    /// The action behind a route's scope (`route_scopes::required_scopes`).
    pub(crate) fn for_scope(scope: &str) -> Option<Action> {
        [
            Action::Read,
            Action::Graph,
            Action::Logs,
            Action::Changes,
            Action::Cost,
            Action::Plan,
            Action::Apply,
            Action::Reapply,
            Action::Destroy,
        ]
        .into_iter()
        .find(|a| a.scope() == scope)
    }

    /// Plan, apply, reapply and destroy: they run Terraform in the account.
    pub(crate) fn is_deployment(self) -> bool {
        matches!(
            self,
            Action::Plan | Action::Apply | Action::Reapply | Action::Destroy
        )
    }

    /// The scope this action needs.
    pub(crate) fn scope(self) -> &'static str {
        use crate::route_scopes::*;
        match self {
            Action::Read => SCOPE_READ,
            Action::Graph => SCOPE_GRAPH,
            Action::Logs => SCOPE_LOGS,
            Action::Changes => SCOPE_CHANGES,
            Action::Cost => SCOPE_COST,
            Action::Plan => SCOPE_PLAN,
            Action::Apply => SCOPE_APPLY,
            Action::Reapply => SCOPE_REAPPLY,
            Action::Destroy => SCOPE_DESTROY,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Action::Read => "read",
            Action::Graph => "read the graph of",
            Action::Logs => "read the logs of",
            Action::Changes => "read the changes of",
            Action::Cost => "read the cost of",
            Action::Plan => "plan",
            Action::Apply => "apply",
            Action::Reapply => "reapply",
            Action::Destroy => "destroy",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectAccessMode {
    Claim,
    Entitlements,
}

impl ProjectAccessMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ProjectAccessMode::Claim => "claim",
            ProjectAccessMode::Entitlements => "entitlements",
        }
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

pub(crate) const DEFAULT_ENTITLEMENTS_MAX_AGE_SECONDS: i64 = 90_000;
/// Entitlements may be cached per username for this long.
const ENTITLEMENTS_CACHE_TTL: Duration = Duration::from_secs(30);
/// The compiled access authz is reused for this long.
const AUTHZ_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub(crate) struct AccessConfig {
    pub mode: ProjectAccessMode,
    pub table_name: Option<String>,
    /// `AUTH_ACCESS_TABLE_REGION`; `None` means the Lambda's region.
    pub table_region: Option<String>,
    pub entitlements_max_age_seconds: i64,
    /// `M2M_CLIENT_ID`: identifies bridge (CI) tokens.
    pub bridge_client_id: Option<String>,
    /// A setting that could not be parsed. Entitlements mode then denies every
    /// caller rather than guess.
    pub misconfiguration: Option<String>,
}

impl Default for AccessConfig {
    fn default() -> Self {
        AccessConfig {
            mode: ProjectAccessMode::Claim,
            table_name: None,
            table_region: None,
            entitlements_max_age_seconds: DEFAULT_ENTITLEMENTS_MAX_AGE_SECONDS,
            bridge_client_id: None,
            misconfiguration: None,
        }
    }
}

impl AccessConfig {
    pub(crate) fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Parse the configuration from a variable lookup (the environment in
    /// production).
    pub(crate) fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Self {
        let var = |name: &str| {
            get(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let mut problems: Vec<String> = Vec::new();

        let mode = match var("AUTH_PROJECT_ACCESS").as_deref() {
            None | Some("claim") => ProjectAccessMode::Claim,
            Some("entitlements") => ProjectAccessMode::Entitlements,
            Some(other) => {
                // Unknown values must not silently fall back to the looser
                // claim check.
                problems.push(format!("unknown AUTH_PROJECT_ACCESS '{}'", other));
                ProjectAccessMode::Entitlements
            }
        };

        let entitlements_max_age_seconds = match var("AUTH_ENTITLEMENTS_MAX_AGE_SECONDS") {
            None => DEFAULT_ENTITLEMENTS_MAX_AGE_SECONDS,
            Some(v) => match v.parse::<i64>() {
                Ok(n) if n >= 0 => n,
                _ => {
                    log::error!(
                        "Invalid AUTH_ENTITLEMENTS_MAX_AGE_SECONDS '{}'; using {}",
                        v,
                        DEFAULT_ENTITLEMENTS_MAX_AGE_SECONDS
                    );
                    DEFAULT_ENTITLEMENTS_MAX_AGE_SECONDS
                }
            },
        };

        let table_name = var("AUTH_ACCESS_TABLE_NAME");
        if mode == ProjectAccessMode::Entitlements && table_name.is_none() {
            problems.push("AUTH_ACCESS_TABLE_NAME is not set".to_string());
        }

        AccessConfig {
            mode,
            table_name,
            table_region: var("AUTH_ACCESS_TABLE_REGION"),
            entitlements_max_age_seconds,
            bridge_client_id: var("M2M_CLIENT_ID"),
            misconfiguration: (!problems.is_empty()).then(|| problems.join("; ")),
        }
    }

    /// Whether the trigger's item is recent enough to trust: before its
    /// `expires_at` (DynamoDB's TTL deletes lazily, so this check is what
    /// counts), or, for items written before the trigger set one, no older than
    /// `AUTH_ENTITLEMENTS_MAX_AGE_SECONDS`.
    pub(crate) fn is_fresh(&self, entitlements: &Entitlements, now: i64) -> bool {
        match entitlements.expires_at {
            Some(expires_at) => now < expires_at,
            None => {
                now.saturating_sub(entitlements.updated_at) <= self.entitlements_max_age_seconds
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Callers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Caller {
    /// Minted by the token bridge.
    Ci { principal: String },
    /// Anyone else with verified claims. `None` when the token names no
    /// Cognito username.
    Human { username: Option<String> },
}

pub(crate) fn identify_caller(claims: &Value, bridge_client_id: Option<&str>) -> Caller {
    if crate::route_scopes::is_bridge_token(claims, bridge_client_id) {
        let principal = claims
            .get(crate::token_exchange::PRINCIPAL_CLAIM)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        return Caller::Ci { principal };
    }
    Caller::Human {
        username: human_username(claims),
    }
}

/// The Cognito username: `username` in access tokens, `cognito:username` in
/// ID tokens. Used verbatim; it is the access table key.
pub(crate) fn human_username(claims: &Value) -> Option<String> {
    ["username", "cognito:username"]
        .iter()
        .filter_map(|key| claims.get(*key).and_then(Value::as_str))
        .find(|v| !v.is_empty())
        .map(str::to_string)
}

/// Projects in the configured allowed-projects claim.
pub(crate) fn claim_projects(claims: &Value) -> Vec<String> {
    let key = crate::auth_handler::allowed_projects_claim_key();
    claims
        .get(&key)
        .and_then(Value::as_str)
        .map(|s| {
            s.split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Denials
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AccessError {
    Unauthenticated,
    NoUsername,
    NoEntitlement,
    /// The account is the caller's, but the authz does not give it the
    /// action's scope there.
    InsufficientAccess {
        project: String,
        permission_sets: Vec<String>,
        /// What the authz does give in the account.
        scopes: Vec<String>,
        action: Action,
    },
    /// A person's plan/apply/reapply/destroy with a sign-in older than the
    /// authz allows.
    ReauthenticationRequired,
    /// A CI token whose deploy grants do not list the deployment.
    NotGranted {
        principal: String,
        project: String,
        action: Action,
        target: Box<DeploymentTarget>,
    },
    /// Turning on automatic drift remediation without reapply in the account.
    AutoRemediateNeedsReapply {
        project: String,
    },
    /// Table error, authz error or misconfiguration. The detail is for the
    /// logs only.
    Unavailable(String),
}

impl AccessError {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            AccessError::Unauthenticated => StatusCode::UNAUTHORIZED,
            AccessError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::FORBIDDEN,
        }
    }

    pub(crate) fn body(&self) -> Value {
        match self {
            AccessError::Unauthenticated => {
                json!({ "error": "Missing authentication user context" })
            }
            AccessError::NoUsername => json!({ "error": "Access denied: no username in token" }),
            AccessError::NoEntitlement => json!({ "error": "Access denied to this project" }),
            AccessError::InsufficientAccess {
                project,
                permission_sets,
                scopes,
                action,
            } => {
                let allows = if scopes.is_empty() {
                    "nothing".to_string()
                } else {
                    scopes.join(", ")
                };
                let source = if permission_sets.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", permission_sets.join(", "))
                };
                json!({
                    "error": "insufficient_access",
                    "error_description": format!(
                        "Your access in {}{} allows {}; {} needs {}",
                        project,
                        source,
                        allows,
                        action.as_str(),
                        action.scope()
                    ),
                    "project": project,
                    "scopes": scopes,
                    "required_scope": action.scope(),
                })
            }
            AccessError::ReauthenticationRequired => json!({
                "error": "reauthentication_required",
                "error_description": "This action needs a sign-in from the last 60 minutes; sign in again",
            }),
            AccessError::NotGranted {
                principal,
                project,
                action,
                target,
            } => json!({
                "error": "insufficient_access",
                "error_description": format!(
                    "{} may not {} {} {}: not in its deploy grants",
                    principal,
                    action.as_str(),
                    target.kind,
                    target.name
                ),
                "project": project,
                "deployment_id": target.deployment_id,
                "required_scope": action.scope(),
            }),
            AccessError::AutoRemediateNeedsReapply { project } => json!({
                "error": "insufficient_access",
                "error_description": format!(
                    "Automatic drift remediation also needs {} in {}",
                    crate::route_scopes::SCOPE_REAPPLY,
                    project
                ),
                "project": project,
                "required_scope": crate::route_scopes::SCOPE_REAPPLY,
            }),
            AccessError::Unavailable(_) => json!({
                "error": "temporarily_unavailable",
                "error_description": "Project access could not be checked; try again later",
            }),
        }
    }

    pub(crate) fn rejection(self) -> Rejection {
        if let AccessError::Unavailable(detail) = &self {
            log::error!("Project access unavailable: {}", detail);
        }
        (self.status(), Json(self.body()))
    }
}

fn unavailable(context: &str, e: anyhow::Error) -> AccessError {
    AccessError::Unavailable(format!("{}: {:#}", context, e))
}

// ---------------------------------------------------------------------------
// Context: configuration plus the table
// ---------------------------------------------------------------------------

/// Swapped in by tests for one task, so router tests running in parallel do
/// not see each other's configuration or table.
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct TestOverride {
    pub config: AccessConfig,
    pub store: Arc<dyn AccessStore>,
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static TEST_OVERRIDE: TestOverride;
}

pub(crate) struct AccessContext {
    pub config: AccessConfig,
    store: Option<Arc<dyn AccessStore>>,
    use_cache: bool,
}

impl AccessContext {
    pub(crate) fn current() -> Self {
        #[cfg(test)]
        if let Ok(o) = TEST_OVERRIDE.try_with(Clone::clone) {
            return AccessContext {
                config: o.config,
                store: Some(o.store),
                use_cache: false,
            };
        }
        AccessContext {
            config: AccessConfig::from_env(),
            store: None,
            use_cache: true,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(config: AccessConfig, store: Arc<dyn AccessStore>) -> Self {
        AccessContext {
            config,
            store: Some(store),
            use_cache: false,
        }
    }

    /// The access table. Fails closed on any misconfiguration.
    pub(crate) async fn store(&self) -> Result<Arc<dyn AccessStore>, AccessError> {
        if let Some(problem) = &self.config.misconfiguration {
            return Err(AccessError::Unavailable(format!(
                "project access misconfigured: {}",
                problem
            )));
        }
        let Some(table) = &self.config.table_name else {
            return Err(AccessError::Unavailable(
                "project access misconfigured: AUTH_ACCESS_TABLE_NAME is not set".to_string(),
            ));
        };
        if let Some(store) = &self.store {
            return Ok(store.clone());
        }
        production_store(table, self.config.table_region.as_deref()).await
    }

    /// The user's entitlements item, as stored (stale or not), through the
    /// 30 s cache.
    pub(crate) async fn entitlements(
        &self,
        store: &dyn AccessStore,
        username: &str,
    ) -> Result<Option<Entitlements>, AccessError> {
        if self.use_cache {
            if let Some(cached) = ENTITLEMENTS_CACHE.get(username) {
                return Ok(cached);
            }
        }
        let loaded = store
            .get_entitlements(username)
            .await
            .map_err(|e| unavailable("reading entitlements", e))?;
        if self.use_cache {
            ENTITLEMENTS_CACHE.insert(username, loaded.clone(), ENTITLEMENTS_CACHE_TTL);
        }
        Ok(loaded)
    }

    /// The verified, compiled access authz, through the 60 s cache. Only
    /// successfully compiled authz rules are cached.
    pub(crate) async fn authz(
        &self,
        store: &dyn AccessStore,
    ) -> Result<Arc<AuthzCompiled>, AccessError> {
        let table = self.config.table_name.clone().unwrap_or_default();
        if self.use_cache {
            if let Some(cached) = AUTHZ_CACHE.get(&table) {
                return Ok(cached);
            }
        }
        let item = store
            .get_authz()
            .await
            .map_err(|e| unavailable("reading access authz", e))?
            .ok_or_else(|| {
                AccessError::Unavailable(
                    "no access authz item (PK=AUTHZ#access, SK=CURRENT)".to_string(),
                )
            })?;
        let compiled = Arc::new(
            AuthzCompiled::compile(&item).map_err(|e| unavailable("loading access authz", e))?,
        );
        log::info!(
            "Loaded access authz sha256={} updated_at={}",
            compiled.sha256,
            item.updated_at
        );
        if self.use_cache {
            AUTHZ_CACHE.insert(&table, compiled.clone());
        }
        Ok(compiled)
    }

    /// The token exchange authz text (`PK = AUTHZ#exchange`), through the
    /// 60 s cache. A missing or empty item is an error.
    pub(crate) async fn exchange_authz(&self) -> anyhow::Result<String> {
        self.load_authz_rego(AuthzRegoKind::Exchange).await
    }

    /// The publish authz text (`PK = AUTHZ#publish`), the same way.
    pub(crate) async fn publish_authz(&self) -> anyhow::Result<String> {
        self.load_authz_rego(AuthzRegoKind::Publish).await
    }

    async fn load_authz_rego(&self, kind: AuthzRegoKind) -> anyhow::Result<String> {
        let (label, pk, cache) = match kind {
            AuthzRegoKind::Exchange => ("exchange", "AUTHZ#exchange", &EXCHANGE_AUTHZ_CACHE),
            AuthzRegoKind::Publish => ("publish", "AUTHZ#publish", &PUBLISH_AUTHZ_CACHE),
        };
        let table = self.config.table_name.clone().unwrap_or_default();
        if self.use_cache {
            if let Some(cached) = cache.get(&table) {
                return Ok(cached);
            }
        }
        let store = self
            .store()
            .await
            .map_err(|e| anyhow::anyhow!("access table unavailable: {:?}", e))?;
        let item = match kind {
            AuthzRegoKind::Exchange => store.get_exchange_authz().await?,
            AuthzRegoKind::Publish => store.get_publish_authz().await?,
        }
        .ok_or_else(|| anyhow::anyhow!("no {} authz item (PK={}, SK=CURRENT)", label, pk))?;
        if item.rego.trim().is_empty() {
            return Err(anyhow::anyhow!("{} authz item is empty", label));
        }
        log::info!("Loaded {} authz updated_at={}", label, item.updated_at);
        if self.use_cache {
            cache.insert(&table, item.rego.clone());
        }
        Ok(item.rego)
    }

    /// The item if it is still fresh (see [`AccessConfig::is_fresh`]).
    pub(crate) fn fresh(
        &self,
        item: Option<Entitlements>,
        username: &str,
        now: i64,
    ) -> Option<Entitlements> {
        item.filter(|e| {
            let fresh = self.config.is_fresh(e, now);
            if !fresh {
                log::warn!(
                    "Ignoring stale entitlements for {} (updated_at {}, expires_at {:?}, max age {} s)",
                    username,
                    e.updated_at,
                    e.expires_at,
                    self.config.entitlements_max_age_seconds
                );
            }
            fresh
        })
    }
}

#[cfg(feature = "aws")]
async fn production_store(
    table: &str,
    region: Option<&str>,
) -> Result<Arc<dyn AccessStore>, AccessError> {
    type Stores = HashMap<(String, Option<String>), Arc<dyn AccessStore>>;
    static STORES: LazyLock<tokio::sync::Mutex<Stores>> =
        LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));

    let key = (table.to_string(), region.map(str::to_string));
    let mut stores = STORES.lock().await;
    if let Some(store) = stores.get(&key) {
        return Ok(store.clone());
    }
    let store: Arc<dyn AccessStore> =
        Arc::new(store::DynamoAccessStore::new(key.0.clone(), key.1.clone()).await);
    stores.insert(key, store.clone());
    Ok(store)
}

#[cfg(not(feature = "aws"))]
async fn production_store(
    _table: &str,
    _region: Option<&str>,
) -> Result<Arc<dyn AccessStore>, AccessError> {
    Err(AccessError::Unavailable(
        "the access table needs an AWS build (it is DynamoDB)".to_string(),
    ))
}

/// Per-username cache of entitlements items (including "no item").
pub(crate) struct EntitlementsCache {
    entries: Mutex<HashMap<String, (Instant, Option<Entitlements>)>>,
}

const ENTITLEMENTS_CACHE_MAX_ENTRIES: usize = 10_000;

static ENTITLEMENTS_CACHE: LazyLock<EntitlementsCache> = LazyLock::new(EntitlementsCache::new);

impl EntitlementsCache {
    pub(crate) fn new() -> Self {
        EntitlementsCache {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn get(&self, username: &str) -> Option<Option<Entitlements>> {
        let entries = self.entries.lock().ok()?;
        entries
            .get(username)
            .filter(|(expires, _)| *expires > Instant::now())
            .map(|(_, value)| value.clone())
    }

    pub(crate) fn insert(&self, username: &str, value: Option<Entitlements>, ttl: Duration) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        if entries.len() >= ENTITLEMENTS_CACHE_MAX_ENTRIES {
            entries.retain(|_, (expires, _)| *expires > now);
            if entries.len() >= ENTITLEMENTS_CACHE_MAX_ENTRIES {
                entries.clear();
            }
        }
        entries.insert(username.to_string(), (now + ttl, value));
    }
}

/// The compiled authz of one table.
struct AuthzAccessCache {
    entry: Mutex<Option<(String, Instant, Arc<AuthzCompiled>)>>,
}

static AUTHZ_CACHE: AuthzAccessCache = AuthzAccessCache {
    entry: Mutex::new(None),
};

impl AuthzAccessCache {
    fn get(&self, table: &str) -> Option<Arc<AuthzCompiled>> {
        let entry = self.entry.lock().ok()?;
        entry
            .as_ref()
            .filter(|(t, expires, _)| t == table && *expires > Instant::now())
            .map(|(_, _, authz)| authz.clone())
    }

    fn insert(&self, table: &str, authz: Arc<AuthzCompiled>) {
        if let Ok(mut entry) = self.entry.lock() {
            *entry = Some((table.to_string(), Instant::now() + AUTHZ_CACHE_TTL, authz));
        }
    }
}

/// The authz items whose `rego` text is returned rather than compiled here.
#[derive(Clone, Copy)]
enum AuthzRegoKind {
    Exchange,
    Publish,
}

/// One authz item's `rego` text, for one table.
struct AuthzRegoCache {
    entry: Mutex<Option<(String, Instant, String)>>,
}

static EXCHANGE_AUTHZ_CACHE: AuthzRegoCache = AuthzRegoCache {
    entry: Mutex::new(None),
};

static PUBLISH_AUTHZ_CACHE: AuthzRegoCache = AuthzRegoCache {
    entry: Mutex::new(None),
};

impl AuthzRegoCache {
    fn get(&self, table: &str) -> Option<String> {
        let entry = self.entry.lock().ok()?;
        entry
            .as_ref()
            .filter(|(t, expires, _)| t == table && *expires > Instant::now())
            .map(|(_, _, rego)| rego.clone())
    }

    fn insert(&self, table: &str, rego: String) {
        if let Ok(mut entry) = self.entry.lock() {
            *entry = Some((table.to_string(), Instant::now() + AUTHZ_CACHE_TTL, rego));
        }
    }
}

pub(crate) fn now_epoch() -> i64 {
    chrono::Utc::now().timestamp()
}

// ---------------------------------------------------------------------------
// Decisions
// ---------------------------------------------------------------------------

/// Who the authz is deciding for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Subject {
    pub caller: &'static str,
    /// Cognito username (humans) or `infraweave:principal` (CI).
    pub username: String,
    /// A fresh entitlements item's accounts (humans); `{}` otherwise.
    pub permission_sets: BTreeMap<String, Vec<String>>,
    /// The stored entitlements item's timestamps, fresh or not (humans).
    pub entitlements_updated_at: Option<i64>,
    pub entitlements_expires_at: Option<i64>,
}

/// What a plan, apply, reapply or destroy will change, taken from the final
/// payload right before the runner starts (the request body for apply and
/// plan, the stored deployment record for reapply and destroy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeploymentTarget {
    pub region: String,
    pub environment: String,
    pub deployment_id: String,
    /// `module` or `stack`.
    pub kind: String,
    pub name: String,
    pub track: String,
    pub version: String,
    pub auto_remediate: bool,
}

impl DeploymentTarget {
    pub(crate) fn from_payload(payload: &env_defs::ApiInfraPayload) -> Self {
        DeploymentTarget {
            region: payload.region.clone(),
            environment: payload.environment.clone(),
            deployment_id: payload.deployment_id.clone(),
            kind: payload.module_type.clone(),
            name: payload.module.clone(),
            track: payload.module_track.clone(),
            version: payload.module_version.clone(),
            auto_remediate: payload.drift_detection.auto_remediate,
        }
    }
}

/// One request for the authz to decide.
#[derive(Debug, Clone)]
pub(crate) struct AccessRequest<'a> {
    pub project: &'a str,
    pub action: Action,
    /// Present for plan, apply, reapply and destroy.
    pub target: Option<&'a DeploymentTarget>,
}

/// The authz input (see the contract / README).
pub(crate) fn authz_input(
    subject: &Subject,
    claims: &Value,
    request: Option<&AccessRequest>,
    now: i64,
) -> Value {
    let mut input = json!({
        "caller": subject.caller,
        "username": subject.username,
        "permission_sets": subject.permission_sets,
        "claim_projects": claim_projects(claims),
        "scopes": crate::route_scopes::token_scopes(claims),
        "claims": claims,
        "now": now,
    });
    if let Some(request) = request {
        input["project"] = json!(request.project);
        input["scope"] = json!(request.action.scope());
        if let Some(t) = request.target {
            input["request"] = json!({
                "action": request.action.as_str(),
                "project": request.project,
                "region": t.region,
                "environment": t.environment,
                "deployment_id": t.deployment_id,
                "kind": t.kind,
                "name": t.name,
                "track": t.track,
                "version": t.version,
                "auto_remediate": t.auto_remediate,
            });
        }
    }
    input
}

/// Run the access authz for the caller of these verified claims, for one
/// request or only for its `projects`.
pub(crate) async fn evaluate(
    ctx: &AccessContext,
    claims: &Value,
    request: Option<&AccessRequest<'_>>,
) -> Result<(Subject, AuthzAccessDecision), AccessError> {
    let (caller, username) = match identify_caller(claims, ctx.config.bridge_client_id.as_deref()) {
        Caller::Ci { principal } => ("ci", principal),
        Caller::Human { username: None } => return Err(AccessError::NoUsername),
        Caller::Human {
            username: Some(username),
        } => ("human", username),
    };
    let store = ctx.store().await?;

    let mut subject = Subject {
        caller,
        username,
        permission_sets: BTreeMap::new(),
        entitlements_updated_at: None,
        entitlements_expires_at: None,
    };
    if caller == "human" {
        let item = ctx.entitlements(store.as_ref(), &subject.username).await?;
        subject.entitlements_updated_at = item.as_ref().map(|e| e.updated_at);
        subject.entitlements_expires_at = item.as_ref().and_then(|e| e.expires_at);
        if let Some(fresh) = ctx.fresh(item, &subject.username, now_epoch()) {
            subject.permission_sets = fresh.accounts;
        }
    }

    let authz = ctx.authz(store.as_ref()).await?;
    let decision = authz
        .evaluate(
            &authz_input(&subject, claims, request, now_epoch()),
            request.is_some(),
        )
        .map_err(|e| {
            AccessError::Unavailable(format!(
                "access authz sha256={} failed: {:#}",
                authz.sha256, e
            ))
        })?;
    Ok((subject, decision))
}

/// Turn a request decision into the response: allowed, `Access denied to
/// this project` (nothing there), `insufficient_access`, or
/// `reauthentication_required`.
pub(crate) fn request_outcome(
    subject: &Subject,
    decision: &AuthzAccessDecision,
    request: &AccessRequest,
) -> Result<(), AccessError> {
    if decision.allow {
        return Ok(());
    }
    let (project, action) = (request.project, request.action);
    let Some(scopes) = decision.projects.get(project) else {
        log::warn!(
            "{} ({}) has no access to project {}",
            subject.username,
            subject.caller,
            project
        );
        return Err(AccessError::NoEntitlement);
    };
    let reason = |r: &str| decision.deny_reasons.contains(r);
    log::warn!(
        "{} ({}) has [{}] in project {}; {} ({}) denied, reasons {:?}",
        subject.username,
        subject.caller,
        scopes.iter().cloned().collect::<Vec<_>>().join(", "),
        project,
        action.as_str(),
        action.scope(),
        decision.deny_reasons
    );
    if scopes.contains(action.scope()) {
        if reason("sign_in_age") {
            return Err(AccessError::ReauthenticationRequired);
        }
        if let (true, Some(target)) = (reason("not_granted"), request.target) {
            return Err(AccessError::NotGranted {
                principal: subject.username.clone(),
                project: project.to_string(),
                action,
                target: Box::new(target.clone()),
            });
        }
        if reason("auto_remediate") {
            return Err(AccessError::AutoRemediateNeedsReapply {
                project: project.to_string(),
            });
        }
    }
    Err(AccessError::InsufficientAccess {
        project: project.to_string(),
        permission_sets: subject
            .permission_sets
            .get(project)
            .cloned()
            .unwrap_or_default(),
        scopes: scopes.iter().cloned().collect(),
        action,
    })
}

/// The account check every request needs: the project must be in the token's
/// allowed-projects claim; without an authenticated user, `mode` decides.
pub(crate) async fn ensure_claim_access(
    mode: AuthMode,
    headers: &HeaderMap,
    project: &str,
) -> Result<(), Rejection> {
    crate::http_authz::ensure_access(mode, headers, project).await
}

/// Authorize a read or sensitive read of `project` (no deployment target).
///
/// Every request needs the account in the token's claim. Plain reads stop
/// there; sensitive reads also need the access authz to give the action's
/// scope in the account (people in entitlements mode, CI tokens always).
pub(crate) async fn ensure_project_access(
    mode: AuthMode,
    headers: &HeaderMap,
    project: &str,
    action: Action,
) -> Result<(), Rejection> {
    authorize(mode, headers, project, action, None).await
}

/// Authorize a plan, apply, reapply or destroy of this payload. Call it with
/// the final payload, right before the runner starts, so the authz sees
/// exactly what will be changed.
pub(crate) async fn ensure_deployment_access(
    mode: AuthMode,
    headers: &HeaderMap,
    action: Action,
    payload: &env_defs::ApiInfraPayload,
) -> Result<(), Rejection> {
    let target = DeploymentTarget::from_payload(payload);
    authorize(mode, headers, &payload.project_id, action, Some(&target)).await
}

async fn authorize(
    mode: AuthMode,
    headers: &HeaderMap,
    project: &str,
    action: Action,
    target: Option<&DeploymentTarget>,
) -> Result<(), Rejection> {
    ensure_claim_access(mode, headers, project).await?;
    if action == Action::Read || headers.get("x-auth-user").is_none() {
        return Ok(());
    }

    let ctx = AccessContext::current();
    let claims = crate::http_authz::extract_verified_claims(headers);
    let is_ci = claims.as_ref().is_some_and(|c| {
        crate::route_scopes::is_bridge_token(c, ctx.config.bridge_client_id.as_deref())
    });
    // People in claim mode keep the claim check alone; CI tokens always go
    // through the authz (their deploy grants live there).
    if ctx.config.mode == ProjectAccessMode::Claim && !is_ci {
        return Ok(());
    }
    let Some(claims) = claims else {
        // The authz only trusts gateway-verified claims.
        log::warn!("Authenticated request without verified claims; denying project access");
        return Err(AccessError::NoEntitlement.rejection());
    };

    let request = AccessRequest {
        project,
        action,
        target,
    };
    let result = match evaluate(&ctx, &claims, Some(&request)).await {
        Ok((subject, decision)) => request_outcome(&subject, &decision, &request),
        Err(e) => Err(e),
    };
    result.map_err(AccessError::rejection)
}
