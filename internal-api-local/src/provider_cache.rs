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

use anyhow::{anyhow, Context, Result};
use env_common::interface::GenericCloudHandler;
use env_defs::{ApiInfraPayload, CloudProvider, TfLockProvider};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

/// The files the runner looks for per provider.
const CATEGORIES: &[&str] = &["provider_binary", "shasum", "signature"];
const DOWNLOAD_ATTEMPTS: u32 = 3;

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
/// the `providers` bucket. A no-op unless PROVIDER_CACHE_DIR is set.
pub async fn ensure_providers(payload: &ApiInfraPayload) -> Result<()> {
    let Some(dir) = cache_dir() else {
        return Ok(());
    };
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
    for provider in &module.tf_lock_providers {
        for category in CATEGORIES {
            if let Err(e) = ensure_file(&handler, &dir, provider, category).await {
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
    }
    Ok(())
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
