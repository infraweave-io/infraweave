// Re-export all scaffold utilities from the library crate
pub use integration_tests::scaffold::*;

use env_common::errors::ModuleError;
use env_common::interface::GenericCloudHandler;
use std::env;

#[allow(dead_code)]
pub async fn build_and_publish_module(
    handler: &GenericCloudHandler,
    manifest_path: &str,
    track: &str,
    version_arg: Option<&str>,
) -> anyhow::Result<(), ModuleError> {
    match env_common::build_module(handler, manifest_path, false).await {
        Ok((module, zip)) => {
            env_common::publish_module(handler, version_arg, track, module, zip).await
        }
        Err(e) => Err(e),
    }
}

#[allow(dead_code)]
pub struct EnvGuard {
    key: String,
    old_value: Option<String>,
}

impl EnvGuard {
    #[allow(dead_code)]
    pub fn set(key: &str, new_value: &str) -> Self {
        let key_str = key.to_string();
        // Record the current state of the variable
        let old_value = env::var(&key_str).ok();

        // Set the new temporary value
        env::set_var(&key_str, new_value);

        EnvGuard {
            key: key_str,
            old_value,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.old_value {
            Some(value) => env::set_var(&self.key, value),
            None => env::remove_var(&self.key),
        }
    }
}
