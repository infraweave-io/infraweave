pub mod errors;
pub mod interface;
pub mod logic;
#[cfg(feature = "otel")]
pub mod telemetry;

pub use interface::DeploymentStatusHandler;

pub const ALLOWED_TRACKS: [&str; 5] = ["stable", "rc", "beta", "alpha", "dev"];

pub use logic::{
    build_module, build_stack, download_provider_to_vec, download_to_vec_from_modules,
    get_modules_download_url, insert_request_event, promote_stack, publish_module,
    publish_provider, publish_stack, submit_claim_job,
};
