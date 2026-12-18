//! The access Rego authz (`package infraweave.access`).
//!
//! The authz text comes from the access table (see `store::AuthzItem`), is
//! compiled once and reused for 60 s. Every problem (compile or evaluation
//! error, an output of the wrong shape) is an error; the caller turns it into
//! a 503.

use anyhow::{anyhow, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

use super::store::AuthzItem;
use crate::publish_auth::json_to_rego_value;
use crate::route_scopes::PROJECT_SCOPES;
use crate::token_exchange::query_rule;

const PROJECTS_QUERY: &str = "data.infraweave.access.projects";
const ALLOW_QUERY: &str = "data.infraweave.access.allow";
const DENY_REASONS_QUERY: &str = "data.infraweave.access.deny_reasons";
/// Why `allow` is false, beyond a missing scope; the API turns each into a
/// specific error.
pub(crate) const DENY_REASONS: [&str; 3] = ["sign_in_age", "not_granted", "auto_remediate"];
const MAX_PROJECT_KEY_CHARS: usize = 128;

/// A compiled authz. Cloning the engine per evaluation keeps one request's
/// input out of another's.
pub(crate) struct AuthzCompiled {
    engine: regorus::Engine,
    /// Hash of the text, computed here; only logged, to tell versions apart.
    pub sha256: String,
}

/// What the authz said about one caller.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct AuthzAccessDecision {
    /// Account id -> the project scopes the caller holds there.
    pub projects: BTreeMap<String, BTreeSet<String>>,
    /// Only meaningful when the input named a project and a scope.
    pub allow: bool,
    /// Subset of [`DENY_REASONS`]; only evaluated with `allow`.
    pub deny_reasons: BTreeSet<String>,
}

pub(crate) fn sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

impl AuthzCompiled {
    pub(crate) fn compile(item: &AuthzItem) -> Result<Self> {
        let mut engine = regorus::Engine::new();
        engine
            .add_policy("access.rego".to_string(), item.rego.clone())
            .map_err(|e| anyhow!("access authz does not compile: {}", e))?;
        Ok(AuthzCompiled {
            engine,
            sha256: sha256_hex(&item.rego),
        })
    }

    /// Evaluate `projects`, and `allow` when `decide_request` is set (the
    /// input names a project and the scope the request needs).
    pub(crate) fn evaluate(
        &self,
        input: &Value,
        decide_request: bool,
    ) -> Result<AuthzAccessDecision> {
        let mut engine = self.engine.clone();
        engine.set_input(json_to_rego_value(input)?);

        let projects = parse_projects(query_rule(&mut engine, PROJECTS_QUERY)?)?;
        let allow = if decide_request {
            match query_rule(&mut engine, ALLOW_QUERY)? {
                None => false,
                Some(regorus::Value::Bool(allow)) => allow,
                Some(other) => {
                    return Err(anyhow!(
                        "access authz returned non-boolean allow: {:?}",
                        other
                    ))
                }
            }
        } else {
            false
        };
        let deny_reasons = if decide_request {
            parse_deny_reasons(query_rule(&mut engine, DENY_REASONS_QUERY)?)?
        } else {
            BTreeSet::new()
        };
        Ok(AuthzAccessDecision {
            projects,
            allow,
            deny_reasons,
        })
    }
}

fn valid_project_key(key: &str) -> bool {
    (1..=MAX_PROJECT_KEY_CHARS).contains(&key.chars().count())
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// `projects` must be an object of project id -> array of project scopes (a
/// Rego set serializes as an array). Undefined (no rule matched) is no
/// projects; an unknown scope is an error, not ignored, so a typo in the
/// authz shows up instead of silently granting less.
fn parse_projects(value: Option<regorus::Value>) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    let Value::Object(map) = serde_json::to_value(&value)? else {
        return Err(anyhow!("access authz projects is not an object"));
    };
    map.into_iter()
        .map(|(project, scopes)| {
            if !valid_project_key(&project) {
                return Err(anyhow!(
                    "access authz projects has an invalid key {:?}",
                    project
                ));
            }
            let Value::Array(scopes) = scopes else {
                return Err(anyhow!(
                    "access authz gives {} {} instead of a set of scopes",
                    project,
                    scopes
                ));
            };
            let scopes = scopes
                .into_iter()
                .map(|scope| match scope.as_str() {
                    Some(s) if PROJECT_SCOPES.contains(&s) => Ok(s.to_string()),
                    _ => Err(anyhow!(
                        "access authz gives {} the unknown scope {}",
                        project,
                        scope
                    )),
                })
                .collect::<Result<BTreeSet<String>>>()?;
            Ok((project, scopes))
        })
        .collect()
}

/// `deny_reasons` must be a set of known reasons; undefined is none.
fn parse_deny_reasons(value: Option<regorus::Value>) -> Result<BTreeSet<String>> {
    let Some(value) = value else {
        return Ok(BTreeSet::new());
    };
    let Value::Array(reasons) = serde_json::to_value(&value)? else {
        return Err(anyhow!("access authz deny_reasons is not a set"));
    };
    reasons
        .into_iter()
        .map(|r| match r.as_str() {
            Some(r) if DENY_REASONS.contains(&r) => Ok(r.to_string()),
            _ => Err(anyhow!("access authz gives the unknown deny reason {}", r)),
        })
        .collect()
}
