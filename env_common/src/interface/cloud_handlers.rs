use core::panic;
use std::{future::Future, pin::Pin, process::exit, sync::Arc};

use async_trait::async_trait;
#[cfg(feature = "aws")]
use env_aws_direct::AwsCloudProvider as AwsDirectCloudProvider;
#[cfg(feature = "azure")]
use env_azure::AzureCloudProvider;
use env_defs::{
    CloudProvider, CloudProviderCommon, Dependent, DeploymentResp, EventData,
    GenericFunctionResponse, InfraChangeRecord, JobStatus, LogData, ModuleResp, NotificationData,
    PolicyResp, ProjectData, ProviderResp,
};
use serde_json::Value;

use crate::logic::{
    insert_event, insert_infra_change_record, publish_notification, publish_policy, read_logs,
    set_deployment, OCIRegistryProvider, PROJECT_ID, REGION,
};

#[derive(Clone)]
pub struct GenericCloudHandler {
    provider: Arc<dyn CloudProvider>,
    oci_registry: Option<OCIRegistryProvider>,
}

impl GenericCloudHandler {
    /// Factory method that picks the right provider based on an environment variable.
    pub async fn default() -> Self {
        Self::factory(PROJECT_ID.get().cloned(), REGION.get().cloned(), None).await
    }
    pub async fn custom(function_endpoint: &str) -> Self {
        Self::factory(
            PROJECT_ID.get().cloned(),
            REGION.get().cloned(),
            Some(function_endpoint.to_string()),
        )
        .await
    }
    pub async fn region(region: &str) -> Self {
        Self::factory(PROJECT_ID.get().cloned(), Some(region.to_string()), None).await
    }
    pub async fn workload(project_id: &str, region: &str) -> Self {
        Self::factory(Some(project_id.to_string()), Some(region.to_string()), None).await
    }
    pub async fn central() -> Self {
        Self::factory(Some("central".to_string()), REGION.get().cloned(), None).await
    }
    pub fn get_oci_client(&self) -> Option<&OCIRegistryProvider> {
        self.oci_registry.as_ref()
    }

    /// Construct a handler with an injected provider (e.g. for tests with a mock).
    #[cfg(test)]
    pub fn with_provider(
        provider: Arc<dyn CloudProvider>,
        oci_registry: Option<OCIRegistryProvider>,
    ) -> Self {
        Self {
            provider,
            oci_registry,
        }
    }

    async fn factory(
        project_id: Option<String>,
        region: Option<String>,
        function_endpoint: Option<String>,
    ) -> Self {
        let provider: Arc<dyn CloudProvider> = match provider_name().as_str() {
            #[cfg(feature = "azure")]
            "azure" => {
                let project_id = match project_id {
                    Some(p) => p,
                    None => match env_azure::get_project_id().await {
                        Ok(p) => p,
                        Err(e) => {
                            eprintln!("Error initializing: {:?}", e);
                            exit(1);
                        }
                    },
                };
                let region = match region {
                    Some(r) => r,
                    None => env_azure::get_region().await,
                };
                Arc::new(AzureCloudProvider {
                    project_id: project_id.to_string(),
                    region: region.to_string(),
                    function_endpoint,
                })
            }
            #[cfg(not(feature = "azure"))]
            "azure" => exit_not_compiled("azure"),
            #[cfg(feature = "aws")]
            "aws" | "aws_direct" => {
                let region = match region {
                    Some(r) => r,
                    None => env_aws_direct::get_region().await,
                };
                let project_id = match project_id {
                    Some(p) => p,
                    None => match env_aws_direct::get_project_id().await {
                        Ok(p) => p,
                        Err(e) => {
                            eprintln!("Error initializing: {:?}", e);
                            exit(1);
                        }
                    },
                };
                Arc::new(AwsDirectCloudProvider {
                    project_id: project_id.to_string(),
                    region: region.to_string(),
                    function_endpoint,
                })
            }
            #[cfg(not(feature = "aws"))]
            "aws" | "aws_direct" => exit_not_compiled("aws"),
            "http" | "none" => Arc::new(super::NoCloudProvider {
                project_id: project_id.unwrap_or_default(),
                region: region.unwrap_or_default(),
                function_endpoint,
            }),
            _ => panic!("Unsupported provider: {}", provider_name()),
        };
        let oci_registry = match std::env::var("OCI_REGISTRY_URI") {
            Ok(oci_registry) => {
                let oci_username = std::env::var("OCI_REGISTRY_USERNAME").ok();
                let oci_password = std::env::var("OCI_REGISTRY_PASSWORD").ok();
                Some(OCIRegistryProvider::new(
                    oci_registry,
                    oci_username,
                    oci_password,
                ))
            }
            Err(_) => None,
        };
        Self {
            provider,
            oci_registry,
        }
    }

    pub async fn copy_with_region(&self, new_region: &str) -> Self {
        let project_id = self.get_project_id().to_string();
        let function_endpoint = self.get_function_endpoint();
        Self::factory(
            Some(project_id),
            Some(new_region.to_string()),
            function_endpoint,
        )
        .await
    }
}

#[async_trait]
impl CloudProviderCommon for GenericCloudHandler {
    async fn set_deployment(
        &self,
        deployment: &DeploymentResp,
        is_plan: bool,
    ) -> Result<(), anyhow::Error> {
        set_deployment(self, deployment, is_plan).await
    }
    async fn insert_infra_change_record(
        &self,
        infra_change_record: InfraChangeRecord,
    ) -> Result<String, anyhow::Error> {
        insert_infra_change_record(self, infra_change_record).await
    }
    async fn insert_event(&self, event: EventData) -> Result<String, anyhow::Error> {
        insert_event(self, event).await
    }
    async fn publish_notification(
        &self,
        notification: NotificationData,
    ) -> Result<String, anyhow::Error> {
        publish_notification(self, notification).await
    }
    async fn read_logs(&self, job_id: &str) -> Result<Vec<LogData>, anyhow::Error> {
        read_logs(self, PROJECT_ID.get().unwrap(), job_id).await
    }
    async fn publish_policy(
        &self,
        manifest_path: &str,
        environment: &str,
    ) -> Result<(), anyhow::Error> {
        publish_policy(self, manifest_path, environment).await
    }
}

#[async_trait]
impl CloudProvider for GenericCloudHandler {
    fn get_project_id(&self) -> &str {
        self.provider.get_project_id()
    }
    async fn get_user_id(&self) -> Result<String, anyhow::Error> {
        self.provider.get_user_id().await
    }
    fn get_region(&self) -> &str {
        self.provider.get_region()
    }
    fn get_function_endpoint(&self) -> Option<String> {
        self.provider.get_function_endpoint()
    }
    fn get_cloud_provider(&self) -> &str {
        self.provider.get_cloud_provider()
    }
    fn get_backend_provider(&self) -> &str {
        self.provider.get_backend_provider()
    }
    fn get_storage_basepath(&self) -> String {
        self.provider.get_storage_basepath()
    }
    async fn get_backend_provider_arguments(
        &self,
        environment: &str,
        deployment_id: &str,
    ) -> serde_json::Value {
        self.provider
            .get_backend_provider_arguments(environment, deployment_id)
            .await
    }
    async fn set_backend(
        &self,
        exec: &mut tokio::process::Command,
        deployment_id: &str,
        environment: &str,
    ) {
        self.provider
            .set_backend(exec, deployment_id, environment)
            .await
    }
    async fn get_current_job_id(&self) -> Result<String, anyhow::Error> {
        self.provider.get_current_job_id().await
    }
    async fn get_project_map(&self) -> Result<Value, anyhow::Error> {
        self.provider.get_project_map().await
    }
    async fn get_all_regions(&self) -> Result<Vec<String>, anyhow::Error> {
        self.provider.get_all_regions().await
    }
    async fn run_function(
        &self,
        payload: &Value,
    ) -> Result<GenericFunctionResponse, anyhow::Error> {
        self.provider.run_function(payload).await
    }
    fn read_db_generic(
        &self,
        table: &str,
        query: &Value,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Value>, anyhow::Error>> + Send>> {
        self.provider.read_db_generic(table, query)
    }
    async fn get_latest_module_version(
        &self,
        module: &str,
        track: &str,
    ) -> Result<Option<ModuleResp>, anyhow::Error> {
        self.provider.get_latest_module_version(module, track).await
    }
    async fn get_latest_stack_version(
        &self,
        stack: &str,
        track: &str,
    ) -> Result<Option<ModuleResp>, anyhow::Error> {
        self.provider.get_latest_stack_version(stack, track).await
    }
    async fn get_latest_provider_version(
        &self,
        provider: &str,
    ) -> Result<Option<ProviderResp>, anyhow::Error> {
        self.provider.get_latest_provider_version(provider).await
    }
    async fn generate_presigned_url(
        &self,
        key: &str,
        bucket: &str,
    ) -> Result<String, anyhow::Error> {
        self.provider.generate_presigned_url(key, bucket).await
    }
    async fn upload_file_base64(
        &self,
        key: &str,
        bucket: &str,
        base64_content: &str,
    ) -> Result<(), anyhow::Error> {
        self.provider
            .upload_file_base64(key, bucket, base64_content)
            .await
    }
    async fn upload_file_url(
        &self,
        key: &str,
        bucket: &str,
        url: &str,
    ) -> Result<(), anyhow::Error> {
        self.provider.upload_file_url(key, bucket, url).await
    }
    async fn transact_write(&self, items: &serde_json::Value) -> Result<(), anyhow::Error> {
        self.provider.transact_write(items).await
    }
    async fn get_all_latest_module(&self, track: &str) -> Result<Vec<ModuleResp>, anyhow::Error> {
        self.provider.get_all_latest_module(track).await
    }
    async fn get_all_latest_stack(&self, track: &str) -> Result<Vec<ModuleResp>, anyhow::Error> {
        self.provider.get_all_latest_stack(track).await
    }
    async fn get_all_latest_provider(&self) -> Result<Vec<ProviderResp>, anyhow::Error> {
        self.provider.get_all_latest_provider().await
    }
    async fn get_all_module_versions(
        &self,
        module: &str,
        track: &str,
    ) -> Result<Vec<ModuleResp>, anyhow::Error> {
        self.provider.get_all_module_versions(module, track).await
    }
    async fn get_all_stack_versions(
        &self,
        stack: &str,
        track: &str,
    ) -> Result<Vec<ModuleResp>, anyhow::Error> {
        self.provider.get_all_stack_versions(stack, track).await
    }
    async fn get_module_version(
        &self,
        module: &str,
        track: &str,
        version: &str,
    ) -> Result<Option<ModuleResp>, anyhow::Error> {
        self.provider
            .get_module_version(module, track, version)
            .await
    }
    async fn get_stack_version(
        &self,
        stack: &str,
        track: &str,
        version: &str,
    ) -> Result<Option<ModuleResp>, anyhow::Error> {
        self.provider.get_stack_version(stack, track, version).await
    }
    // Deployment
    async fn get_all_deployments(
        &self,
        environment: &str,
        include_deleted: bool,
    ) -> Result<Vec<DeploymentResp>, anyhow::Error> {
        self.provider
            .get_all_deployments(environment, include_deleted)
            .await
    }
    async fn get_deployment_and_dependents(
        &self,
        deployment_id: &str,
        environment: &str,
        include_deleted: bool,
    ) -> Result<(Option<DeploymentResp>, Vec<Dependent>), anyhow::Error> {
        self.provider
            .get_deployment_and_dependents(deployment_id, environment, include_deleted)
            .await
    }
    async fn get_deployment(
        &self,
        deployment_id: &str,
        environment: &str,
        include_deleted: bool,
    ) -> Result<Option<DeploymentResp>, anyhow::Error> {
        self.provider
            .get_deployment(deployment_id, environment, include_deleted)
            .await
    }
    async fn get_job_status(&self, job_id: &str) -> Result<Option<JobStatus>, anyhow::Error> {
        self.provider.get_job_status(job_id).await
    }
    async fn get_deployments_using_module(
        &self,
        module: &str,
        environment: &str,
        include_deleted: bool,
    ) -> Result<Vec<DeploymentResp>, anyhow::Error> {
        self.provider
            .get_deployments_using_module(module, environment, include_deleted)
            .await
    }
    async fn get_plan_deployment(
        &self,
        deployment_id: &str,
        environment: &str,
        job_id: &str,
    ) -> Result<Option<DeploymentResp>, anyhow::Error> {
        self.provider
            .get_plan_deployment(deployment_id, environment, job_id)
            .await
    }
    async fn get_dependents(
        &self,
        deployment_id: &str,
        environment: &str,
    ) -> Result<Vec<Dependent>, anyhow::Error> {
        self.provider
            .get_dependents(deployment_id, environment)
            .await
    }
    async fn get_deployments_to_driftcheck(&self) -> Result<Vec<DeploymentResp>, anyhow::Error> {
        self.provider.get_deployments_to_driftcheck().await
    }
    async fn get_all_projects(&self) -> Result<Vec<ProjectData>, anyhow::Error> {
        self.provider.get_all_projects().await
    }
    async fn get_current_project(&self) -> Result<ProjectData, anyhow::Error> {
        self.provider.get_current_project().await
    }
    // Event
    async fn get_events(
        &self,
        deployment_id: &str,
        environment: &str,
    ) -> Result<Vec<EventData>, anyhow::Error> {
        self.provider.get_events(deployment_id, environment).await
    }
    async fn get_all_events_between(
        &self,
        start_epoch: u128,
        end_epoch: u128,
    ) -> Result<Vec<EventData>, anyhow::Error> {
        self.provider
            .get_all_events_between(start_epoch, end_epoch)
            .await
    }
    // Change record
    async fn get_change_record(
        &self,
        environment: &str,
        deployment_id: &str,
        job_id: &str,
        change_type: &str,
    ) -> Result<InfraChangeRecord, anyhow::Error> {
        let mut result = if change_type != "PLAN" {
            self.provider
                .get_change_record(environment, deployment_id, job_id, "MUTATE")
                .await
        } else {
            Err(anyhow::Error::msg("Skipping MUTATE for PLAN"))
        };

        if result.is_err() {
            result = self
                .provider
                .get_change_record(environment, deployment_id, job_id, change_type)
                .await;
        }

        result
    }
    // Policy
    async fn get_newest_policy_version(
        &self,
        policy: &str,
        environment: &str,
    ) -> Result<PolicyResp, anyhow::Error> {
        self.provider
            .get_newest_policy_version(policy, environment)
            .await
    }
    async fn get_all_policies(&self, environment: &str) -> Result<Vec<PolicyResp>, anyhow::Error> {
        self.provider.get_all_policies(environment).await
    }
    async fn get_policy_download_url(&self, key: &str) -> Result<String, anyhow::Error> {
        self.provider.get_policy_download_url(key).await
    }
    async fn get_policy(
        &self,
        policy: &str,
        environment: &str,
        version: &str,
    ) -> Result<PolicyResp, anyhow::Error> {
        self.provider.get_policy(policy, environment, version).await
    }
    async fn get_environment_variables(&self) -> Result<serde_json::Value, anyhow::Error> {
        self.provider.get_environment_variables().await
    }
    async fn download_state_file(
        &self,
        environment: &str,
        deployment_id: &str,
        output: Option<String>,
    ) -> Result<(), anyhow::Error> {
        self.provider
            .download_state_file(environment, deployment_id, output)
            .await
    }
}

impl GenericCloudHandler {
    pub async fn get_change_record_json(
        &self,
        environment: &str,
        deployment_id: &str,
        job_id: &str,
        command: &str,
    ) -> Result<Value, anyhow::Error> {
        let change_type = command.to_uppercase();

        let change_record = self
            .get_change_record(environment, deployment_id, job_id, &change_type)
            .await?;

        let presigned_url = self
            .generate_presigned_url(&change_record.plan_raw_json_key, "change_records")
            .await?;

        let client = reqwest::Client::new();
        let json_content = client
            .get(&presigned_url)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to download Terraform JSON output: {}", e))?
            .text()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to read Terraform JSON response: {}", e))?;

        let terraform_json: Value = serde_json::from_str(&json_content)
            .map_err(|e| anyhow::anyhow!("Failed to parse Terraform JSON output: {}", e))?;

        Ok(terraform_json)
    }
}

pub async fn initialize_project_id_and_region() -> String {
    // Check if HTTP mode is enabled - if so, skip AWS SDK calls and output
    let is_http_mode = http_client::is_http_mode_enabled();
    let has_local_provider_endpoints = env_utils::runtime_env::has_local_provider_endpoints();

    // Opt-in: if INFRAWEAVE_CENTRAL_ROLE_ARN is set, assume that role once at
    // startup. All subsequent env_aws_direct AWS SDK clients will use this
    // identity (auto-refreshed by the SDK).
    #[cfg(feature = "aws")]
    if !is_http_mode && matches!(provider_name().as_str(), "aws" | "aws_direct") {
        let region = std::env::var("AWS_REGION")
            .unwrap_or_else(|_| REGION.get().cloned().unwrap_or_default());
        if let Err(e) = env_aws_direct::init_central_credentials(&region).await {
            eprintln!("Error assuming central role: {:?}", e);
            exit(1);
        }
    }

    // ACCOUNT_ID / AWS_REGION env vars take precedence so callers (runner,
    // reconciler, etc.) can pin the workload identity explicitly without
    // falling through to env_aws_direct's stub.
    let account_id_override = std::env::var("ACCOUNT_ID").ok().filter(|v| !v.is_empty());

    if crate::logic::PROJECT_ID.get().is_none() {
        let project_id = if is_http_mode {
            // In HTTP mode, project_id should come from --project flag.
            // If not set yet, use a placeholder; the actual project arrives per-request.
            "http-mode-no-project".to_string()
        } else if let Some(account_id) = account_id_override.clone() {
            account_id
        } else if has_local_provider_endpoints {
            "000000000000".to_string()
        } else {
            GenericCloudHandler::default()
                .await
                .provider
                .get_project_id()
                .to_string()
        };
        if !is_http_mode {
            eprintln!("Project ID: {}", project_id);
        }
        crate::logic::PROJECT_ID
            .set(project_id.clone())
            .expect("Failed to set PROJECT_ID");
    }
    if crate::logic::REGION.get().is_none() {
        let region = if is_http_mode || has_local_provider_endpoints {
            // In HTTP mode, region is resolved per-request from the claim
            // file (spec.region) or --region flag.  At init time we just
            // need a default so the global REGION OnceLock is populated.
            std::env::var("AWS_REGION").unwrap_or_else(|_| {
                if is_http_mode {
                    "unknown".to_string()
                } else {
                    "us-west-2".to_string()
                }
            })
        } else {
            GenericCloudHandler::default()
                .await
                .provider
                .get_region()
                .to_string()
        };
        if !is_http_mode {
            eprintln!("Region initialized");
        }
        crate::logic::REGION
            .set(region)
            .expect("Failed to set REGION");
    }
    crate::logic::PROJECT_ID.get().unwrap().clone()
}

pub fn get_region_env_var() -> &'static str {
    match provider_name().as_str() {
        "aws" => "AWS_REGION",
        "azure" => "AZURE_REGION",
        _ => "REGION",
    }
}

/// Provider-agnostic read of a configuration parameter (AWS SSM Parameter
/// Store, Azure App Configuration / Key Vault, ...). Callers above the cloud
/// boundary should use this instead of reaching into a specific SDK.
#[cfg_attr(not(any(feature = "aws", feature = "azure")), allow(unused_variables))]
pub async fn read_config_parameter(name: &str) -> Result<String, anyhow::Error> {
    match provider_name().as_str() {
        #[cfg(feature = "aws")]
        "aws" | "aws_direct" => env_aws_direct::read_config_parameter(name).await,
        #[cfg(not(feature = "aws"))]
        "aws" | "aws_direct" => Err(http_client::http_auth::cloud_not_compiled("aws")),
        #[cfg(feature = "azure")]
        "azure" => env_azure_direct::read_config_parameter(name).await,
        #[cfg(not(feature = "azure"))]
        "azure" => Err(http_client::http_auth::cloud_not_compiled("azure")),
        other => Err(anyhow::anyhow!(
            "read_config_parameter is not supported for provider '{}'",
            other
        )),
    }
}

/// Exit like the other initialization errors when PROVIDER names a cloud this
/// binary was built without.
#[cfg(not(all(feature = "aws", feature = "azure")))]
fn exit_not_compiled(provider: &str) -> ! {
    eprintln!(
        "Error initializing: {}",
        http_client::http_auth::cloud_not_compiled(provider)
    );
    exit(1);
}

fn provider_name() -> String {
    std::env::var("CLOUD_PROVIDER")
        .or_else(|_| std::env::var("PROVIDER"))
        .unwrap_or_else(|_| {
            if http_client::is_http_mode_enabled() {
                "http".into()
            } else {
                "aws".into()
            }
        })
        .to_lowercase()
}
