// Re-export all scaffold utilities from the library crate
pub use integration_tests::scaffold::*;

use env_common::errors::ModuleError;
use env_common::interface::GenericCloudHandler;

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
