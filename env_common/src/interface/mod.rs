mod cloud_handlers;
mod deployment_status_handler;
#[cfg(test)]
mod mock_cloud_provider;
mod no_cloud_provider;

pub use cloud_handlers::{
    get_region_env_var, initialize_project_id_and_region, read_config_parameter,
    GenericCloudHandler,
};
pub use deployment_status_handler::{
    drift_check_lease_epoch, next_scheduled_drift_check_epoch, DeploymentStatusHandler,
};

/// Runs a future with AWS credentials scoped to one workload account, as internal-api does per request.
pub use env_aws_direct::with_workload_account;

pub use no_cloud_provider::NoCloudProvider;

#[cfg(test)]
pub use mock_cloud_provider::MockTestCloudProvider as TestCloudProvider;
