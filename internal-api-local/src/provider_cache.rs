//! Provider cache for `infraweave local up`.
//!
//! The runner installs a module's Terraform providers from InfraWeave's
//! provider mirror (the `providers` bucket) before it falls back to the
//! internet. Locally that bucket starts empty with every `local up`, so every
//! job downloaded each provider (~100+ MB) again, and a download that broke off
//! failed the job. Before a run starts, this puts the module's providers into
//! the bucket, from a cache directory that outlives the setup
//! (PROVIDER_CACHE_DIR, a host directory `local up` mounts), downloading only
//! what the cache doesn't have yet.
//!
//! This runs inside the apply request, which the CLI gives up on after 30s.
//! A cold cache (a fresh CI runner) can need minutes for a module with many
//! providers, so files download in parallel and a run waits at most
//! [`BUDGET`] for them. Past that the run starts anyway, its runner downloads
//! what the bucket still lacks, and the downloads carry on in the background
//! to fill the cache for the next run.

use anyhow::{anyhow, Context, Result};
use env_common::interface::GenericCloudHandler;
use env_defs::{ApiInfraPayload, CloudProvider, TfLockProvider};
use futures::stream::{self, StreamExt};
use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// The files the runner looks for per provider.
const CATEGORIES: &[&str] = &["provider_binary", "shasum", "signature"];
const DOWNLOAD_ATTEMPTS: u32 = 3;
/// Files fetched at the same time.
const PARALLEL_DOWNLOADS: usize = 8;
/// How long a run waits for its providers: well inside the CLI's 30s request
/// timeout, leaving room for the rest of the apply request.
const BUDGET: Duration = Duration::from_secs(15);

/// Bucket keys uploaded by this process: the bucket lives as long as it does.
static UPLOADED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

fn cache_dir() -> Option<PathBuf> {
    std::env::var_os("PROVIDER_CACHE_DIR").map(PathBuf::from)
}

/// The runners' platform, e.g. `linux_arm64` (PROVIDER_TARGET).
fn target() -> String {
    std::env::var("PROVIDER_TARGET").unwrap_or_else(|_| "linux_arm64".to_string())
}

/// Puts the providers of the module or stack version `payload` deploys into
/// the `providers` bucket, waiting at most [`BUDGET`] for them. A no-op unless
/// PROVIDER_CACHE_DIR is set.
pub async fn ensure_providers(payload: &ApiInfraPayload) -> Result<()> {
    let Some(dir) = cache_dir() else {
        return Ok(());
    };
    let payload = payload.clone();
    run_within(BUDGET, async move { fill(&payload, dir).await }).await
}

/// Runs `work` in a task of its own and waits at most `budget` for it. An
/// error `work` returns in time is returned; past the budget this returns Ok
/// and `work` carries on in the background.
async fn run_within<F>(budget: Duration, work: F) -> Result<()>
where
    F: Future<Output = Result<()>> + Send + 'static,
{
    let mut task = tokio::spawn(work);
    match tokio::time::timeout(budget, &mut task).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => {
            // A panic in the cache is no reason to refuse the run.
            log::warn!("provider cache: task failed: {}", e);
            Ok(())
        }
        Err(_) => {
            log::warn!(
                "provider cache: still downloading after {}s; starting the run, \
                 which downloads what the bucket lacks itself",
                budget.as_secs()
            );
            Ok(())
        }
    }
}

async fn fill(payload: &ApiInfraPayload, dir: PathBuf) -> Result<()> {
    let handler = GenericCloudHandler::default().await;
    let (name, track, version) = (
        payload.module.as_str(),
        payload.module_track.as_str(),
        payload.module_version.as_str(),
    );
    let module = if payload.module_type == "stack" {
        handler.get_stack_version(name, track, version).await?
    } else {
        handler.get_module_version(name, track, version).await?
    };
    let Some(module) = module else {
        return Ok(()); // the run fails on its own, with a better message
    };
    let mut files = Vec::new();
    for provider in &module.tf_lock_providers {
        for category in CATEGORIES {
            files.push(ensure_file_or_warn(&handler, &dir, provider, category));
        }
    }
    stream::iter(files)
        .buffer_unordered(PARALLEL_DOWNLOADS)
        .collect::<Vec<()>>()
        .await;
    Ok(())
}

async fn ensure_file_or_warn(
    handler: &GenericCloudHandler,
    dir: &std::path::Path,
    provider: &TfLockProvider,
    category: &str,
) {
    if let Err(e) = ensure_file(handler, dir, provider, category).await {
        // The runner falls back to downloading it itself.
        log::warn!(
            "provider cache: {} {} ({}): {:#}",
            provider.source,
            provider.version,
            category,
            e
        );
    }
}

async fn ensure_file(
    handler: &GenericCloudHandler,
    dir: &std::path::Path,
    provider: &TfLockProvider,
    category: &str,
) -> Result<()> {
    let (url, key) = env_utils::get_provider_url_key(provider, &target(), category).await?;
    if UPLOADED.lock().unwrap().contains(&key) {
        return Ok(());
    }
    let cached = dir.join(&key);
    let bytes = match tokio::fs::read(&cached).await {
        Ok(bytes) => bytes,
        Err(_) => {
            let bytes = download(&url).await?;
            // Write next to it and rename, so a broken run never leaves a
            // partial file the next one would trust.
            if let Some(parent) = cached.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let partial = cached.with_extension("partial");
            tokio::fs::write(&partial, &bytes).await?;
            tokio::fs::rename(&partial, &cached).await?;
            log::info!("provider cache: downloaded {}", key);
            bytes
        }
    };
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
    handler
        .upload_file_base64(&key, "providers", &encoded)
        .await
        .with_context(|| format!("Failed to upload {} to the providers bucket", key))?;
    UPLOADED.lock().unwrap().insert(key);
    Ok(())
}

/// GETs `url`, retrying a download that breaks off.
async fn download(url: &str) -> Result<Vec<u8>> {
    let mut last_error = anyhow!("no attempt made");
    for attempt in 1..=DOWNLOAD_ATTEMPTS {
        let result = async {
            let response = reqwest::get(url).await?.error_for_status()?;
            Ok::<_, reqwest::Error>(response.bytes().await?.to_vec())
        }
        .await;
        match result {
            Ok(bytes) => return Ok(bytes),
            Err(e) => {
                last_error = anyhow!(e).context(format!("downloading {}", url));
                if attempt < DOWNLOAD_ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_secs(2 * attempt as u64)).await;
                }
            }
        }
    }
    Err(last_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    #[tokio::test]
    async fn run_within_returns_an_error_raised_in_time() {
        let result = run_within(Duration::from_secs(5), async { Err(anyhow!("no module")) }).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn run_within_stops_waiting_at_the_budget_and_work_carries_on() {
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        let started = Instant::now();
        let result = run_within(Duration::from_millis(50), async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            flag.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await;
        assert!(result.is_ok());
        assert!(started.elapsed() < Duration::from_millis(250));
        assert!(!done.load(Ordering::SeqCst));

        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            done.load(Ordering::SeqCst),
            "the work stopped at the budget"
        );
    }

    #[tokio::test]
    async fn run_within_does_not_refuse_the_run_on_a_panic() {
        let result = run_within(Duration::from_secs(5), async { panic!("boom") }).await;
        assert!(result.is_ok());
    }
}
