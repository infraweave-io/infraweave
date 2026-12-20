//! Provider-agnostic publish authorization.
//!
//! The model has two pieces, deliberately decoupled from any specific
//! identity provider (GitHub, GitLab, ...):
//!
//! 1. [`PublishIdentity`] - trusted identity facts extracted from JWT claims.
//! 2. [`IdentityProvider`] - knows how to fill a [`PublishIdentity`] from a
//!    provider's claim shape. First-class providers live in their own
//!    submodules (e.g. [`github_oidc`]); everything else falls back to [`raw`].
//! 3. Rego policy - receives `identity` and `request` input and returns the
//!    publish allow/deny decision.
//!
//! The active provider is auto-detected from the JWT `iss` claim. The Rego
//! policy is the access table item `PK = AUTHZ#publish`
//! ([`crate::access::AccessContext::publish_authz`]); without it, publishes are
//! denied.

mod github_oidc;
mod raw;

use anyhow::{anyhow, Result};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishIdentity {
    pub facts: serde_json::Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityProvider {
    /// GitHub Actions OIDC. Exposes trusted GitHub facts; Rego decides which
    /// fact is authoritative for the requested publish operation.
    GitHubOidc,
    /// Generic raw fallback. Exposes trusted facts to Rego without
    /// provider-specific parsing.
    Raw,
}

/// What a caller asks to do with a catalog entry; the Rego input's `request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishRequest<'a> {
    /// `publish`, `promote` or `deprecate`.
    pub action: &'a str,
    pub resource_type: &'a str,
    pub resource_name: &'a str,
    /// The track written to: the published track, the promote target or the
    /// deprecated version's track.
    pub track: Option<&'a str>,
    /// Promote only: the track the version is copied from.
    pub from_track: Option<&'a str>,
}

impl<'a> PublishRequest<'a> {
    pub fn publish(resource_type: &'a str, resource_name: &'a str, track: Option<&'a str>) -> Self {
        Self {
            action: "publish",
            resource_type,
            resource_name,
            track,
            from_track: None,
        }
    }

    pub fn promote(
        resource_type: &'a str,
        resource_name: &'a str,
        from_track: &'a str,
        to_track: &'a str,
    ) -> Self {
        Self {
            action: "promote",
            resource_type,
            resource_name,
            track: Some(to_track),
            from_track: Some(from_track),
        }
    }

    pub fn deprecate(resource_type: &'a str, resource_name: &'a str, track: &'a str) -> Self {
        Self {
            action: "deprecate",
            resource_type,
            resource_name,
            track: Some(track),
            from_track: None,
        }
    }

    /// `module/s3bucket/dev`, or `module/s3bucket/dev->stable` for a promote.
    pub fn describe(&self) -> String {
        let mut desc = format!("{}/{}", self.resource_type, self.resource_name);
        match (self.from_track, self.track) {
            (Some(from), Some(to)) => desc.push_str(&format!("/{}->{}", from, to)),
            (None, Some(track)) => desc.push_str(&format!("/{}", track)),
            _ => {}
        }
        desc
    }
}

/// Issuer URL for GitHub Actions OIDC tokens. The `iss` claim is verified
/// upstream during JWT validation, so it is safe to use for provider routing.
const GITHUB_ACTIONS_ISSUER: &str = "https://token.actions.githubusercontent.com";

impl IdentityProvider {
    /// Pick a provider from the JWT `iss` claim. GitHub Actions tokens route to
    /// the first-class extractor; everything else falls through to the raw
    /// extractor, where the Rego policy is expected to pin the relevant facts.
    pub fn detect(claims: &Value) -> Self {
        let issuer = claims.get("iss").and_then(|v| v.as_str()).unwrap_or("");
        if issuer == GITHUB_ACTIONS_ISSUER {
            Self::GitHubOidc
        } else {
            Self::Raw
        }
    }

    pub fn extract(&self, claims: &Value) -> Option<PublishIdentity> {
        match self {
            Self::GitHubOidc => github_oidc::extract(claims),
            Self::Raw => raw::extract(claims),
        }
    }

    fn as_str(&self) -> &'static str {
        match self {
            Self::GitHubOidc => "github_oidc",
            Self::Raw => "raw",
        }
    }
}

/// Top-level entry: auto-detect the provider from claims, then evaluate the
/// Rego policy. Returns `false` if claims don't yield an identity, or the
/// policy can't be read or evaluated (no publish authz item, for one).
pub async fn check_publish(claims: &Value, request: &PublishRequest<'_>) -> bool {
    let provider = IdentityProvider::detect(claims);
    let Some(identity) = provider.extract(claims) else {
        log::warn!(
            "Publish auth denied: provider={} did not yield an identity",
            provider.as_str()
        );
        return false;
    };

    match check_publish_with_rego(&provider, &identity, request).await {
        Ok(allowed) => {
            if !allowed {
                log_publish_denial(&provider, &identity, request);
            }
            allowed
        }
        Err(e) => {
            log::warn!("Failed to evaluate publish Rego policy: {}", e);
            false
        }
    }
}

fn log_publish_denial(
    provider: &IdentityProvider,
    identity: &PublishIdentity,
    request: &PublishRequest<'_>,
) {
    let email = identity.facts.get("email").and_then(Value::as_str);
    let claims_email = identity
        .facts
        .get("claims")
        .and_then(|claims| claims.get("email"))
        .and_then(Value::as_str);
    let identity_center_user_id = identity
        .facts
        .get("claims")
        .and_then(|claims| claims.get("identities"))
        .and_then(Value::as_array)
        .and_then(|identities| {
            identities.iter().find_map(|identity| {
                let provider_name = identity.get("providerName").and_then(Value::as_str)?;
                if provider_name == "IdentityCenter" {
                    identity.get("userId").and_then(Value::as_str)
                } else {
                    None
                }
            })
        });
    let subject_present = identity.facts.get("subject").is_some();

    log::warn!(
        "Publish auth denied by Rego: provider={}, action={}, resource={}, email_present={}, claims_email_present={}, identity_center_user_id_present={}, subject_present={}",
        provider.as_str(),
        request.action,
        request.describe(),
        email.is_some(),
        claims_email.is_some(),
        identity_center_user_id.is_some(),
        subject_present
    );
}

async fn check_publish_with_rego(
    provider: &IdentityProvider,
    identity: &PublishIdentity,
    request: &PublishRequest<'_>,
) -> Result<bool> {
    let mut engine = regorus::Engine::new();
    engine.add_policy(
        "publish_auth.rego".to_string(),
        publish_rego_policy().await?,
    )?;
    engine.set_input(json_to_rego_value(&publish_rego_input(
        provider, identity, request,
    ))?);

    let result = engine.eval_query("data.infraweave.publish.allow".to_string(), false)?;
    let Some(result) = result.result.first() else {
        return Ok(false);
    };
    let Some(expression) = result.expressions.first() else {
        return Ok(false);
    };

    match &expression.value {
        regorus::Value::Bool(allowed) => Ok(*allowed),
        other => Err(anyhow!(
            "publish policy returned non-boolean allow value: {:?}",
            other
        )),
    }
}

async fn publish_rego_policy() -> Result<String> {
    crate::access::AccessContext::current()
        .publish_authz()
        .await
}

fn publish_rego_input(
    provider: &IdentityProvider,
    identity: &PublishIdentity,
    request: &PublishRequest<'_>,
) -> Value {
    let mut identity_facts = serde_json::Map::new();
    identity_facts.insert("provider".to_string(), serde_json::json!(provider.as_str()));
    identity_facts.extend(identity.facts.clone());

    let mut request_facts = serde_json::Map::new();
    request_facts.insert("action".to_string(), serde_json::json!(request.action));
    request_facts.insert(
        "resource_type".to_string(),
        serde_json::json!(request.resource_type),
    );
    request_facts.insert(
        "resource_name".to_string(),
        serde_json::json!(request.resource_name),
    );
    if let Some(track) = request.track {
        request_facts.insert("track".to_string(), serde_json::json!(track));
    }
    if let Some(from_track) = request.from_track {
        request_facts.insert("from_track".to_string(), serde_json::json!(from_track));
    }

    serde_json::json!({
        "identity": identity_facts,
        "request": request_facts,
    })
}

pub(crate) fn json_to_rego_value(json: &Value) -> Result<regorus::Value> {
    match json {
        Value::Null => Ok(regorus::Value::Null),
        Value::Bool(b) => Ok(regorus::Value::Bool(*b)),
        Value::Number(n) => {
            let Some(f) = n.as_f64() else {
                return Err(anyhow!("invalid JSON number for Rego input"));
            };
            Ok(regorus::Value::Number(f.into()))
        }
        Value::String(s) => Ok(regorus::Value::String(Arc::from(s.as_str()))),
        Value::Array(arr) => {
            let mut values = Vec::with_capacity(arr.len());
            for value in arr {
                values.push(json_to_rego_value(value)?);
            }
            Ok(regorus::Value::Array(Arc::new(values)))
        }
        Value::Object(obj) => {
            let mut values = BTreeMap::new();
            for (key, value) in obj {
                values.insert(
                    regorus::Value::String(Arc::from(key.as_str())),
                    json_to_rego_value(value)?,
                );
            }
            Ok(regorus::Value::Object(Arc::new(values)))
        }
    }
}

#[cfg(test)]
mod tests;
