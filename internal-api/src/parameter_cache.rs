//! Small warm-process TTL cache in front of
//! `env_common::interface::read_config_parameter`.
//!
//! Used for values that live in the cloud parameter store (Rego policy
//! sources, client secrets, ...) and are read on hot request paths. Each
//! cache instance is keyed by parameter name. Reads fail closed: if a value is
//! not cached and the parameter cannot be read (or is empty), an error is
//! returned and nothing is cached.

use anyhow::{anyhow, Result};
use std::{
    collections::BTreeMap,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

struct CachedValue {
    value: String,
    expires_at: Instant,
}

pub(crate) struct ParameterCache {
    /// Human-readable label used in error messages, e.g. "publish Rego policy".
    label: &'static str,
    entries: Mutex<BTreeMap<String, CachedValue>>,
}

impl ParameterCache {
    pub(crate) const fn new(label: &'static str) -> Self {
        Self {
            label,
            entries: Mutex::new(BTreeMap::new()),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, BTreeMap<String, CachedValue>>> {
        self.entries
            .lock()
            .map_err(|_| anyhow!("{} cache mutex poisoned", self.label))
    }

    /// The cached value for `parameter_name`, if present and not expired.
    pub(crate) fn get_cached(&self, parameter_name: &str) -> Result<Option<String>> {
        let entries = self.lock()?;
        Ok(entries
            .get(parameter_name)
            .filter(|cached| cached.expires_at > Instant::now())
            .map(|cached| cached.value.clone()))
    }

    pub(crate) fn insert(
        &self,
        parameter_name: String,
        value: String,
        ttl: Duration,
    ) -> Result<()> {
        let mut entries = self.lock()?;
        entries.insert(
            parameter_name,
            CachedValue {
                value,
                expires_at: Instant::now() + ttl,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }

    /// Return the cached value, or read it from the cloud parameter store and
    /// cache it for `ttl`. Empty values are treated as errors.
    pub(crate) async fn get_or_load(&self, parameter_name: &str, ttl: Duration) -> Result<String> {
        if let Some(value) = self.get_cached(parameter_name)? {
            return Ok(value);
        }

        let value = env_common::interface::read_config_parameter(parameter_name)
            .await
            .map_err(|e| {
                anyhow!(
                    "failed to read {} parameter '{}': {}",
                    self.label,
                    parameter_name,
                    e
                )
            })?;
        if value.trim().is_empty() {
            return Err(anyhow!(
                "{} parameter '{}' is empty",
                self.label,
                parameter_name
            ));
        }
        self.insert(parameter_name.to_string(), value.clone(), ttl)?;
        Ok(value)
    }
}

/// Read a cache TTL (seconds) from `env_var`, falling back to `default_seconds`.
pub(crate) fn ttl_from_env(env_var: &str, default_seconds: u64) -> Duration {
    let seconds = std::env::var(env_var)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(default_seconds);
    Duration::from_secs(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_values_are_keyed_by_name_and_expire() {
        let cache = ParameterCache::new("test");
        cache
            .insert("/a".into(), "one".into(), Duration::from_secs(60))
            .unwrap();
        cache
            .insert("/b".into(), "two".into(), Duration::ZERO)
            .unwrap();

        assert_eq!(cache.get_cached("/a").unwrap().as_deref(), Some("one"));
        assert_eq!(cache.get_cached("/b").unwrap(), None);
        assert_eq!(cache.get_cached("/c").unwrap(), None);

        cache.clear();
        assert_eq!(cache.get_cached("/a").unwrap(), None);
    }
}
