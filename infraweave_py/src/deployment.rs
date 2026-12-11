use crate::{module::Module, stack::Stack, utils::get_variable_mapping};
use anyhow::Result;
use env_common::{
    interface::GenericCloudHandler,
    logic::{destroy_infra, is_deployment_in_progress, is_deployment_plan_in_progress, run_claim},
};
use env_defs::{CloudProvider, InfraChangeRecord, ResourceAction};
use env_defs::{
    DeploymentManifest, DeploymentMetadata, DeploymentResp, DeploymentSpec, DeploymentStatus,
    ExtraData, ModuleResp,
};
use log::info;
use pyo3::Bound;
use pyo3::{create_exception, exceptions::PyException, prelude::*, types::PyDict};
use serde_json::Value;
use std::io::{self, Write};
use std::{thread, time::Duration};
use tokio::runtime::Runtime;

/// Prints a message and immediately flushes stdout to ensure chronological output.
/// This is important when mixing println! with error output or Python prints.
macro_rules! flush_println {
    () => {
        println!();
        let _ = io::stdout().flush();
    };
    ($($arg:tt)*) => {
        println!($($arg)*);
        let _ = io::stdout().flush();
    };
}

/// Prints to stderr and flushes to ensure chronological output with stdout.
macro_rules! flush_eprintln {
    ($($arg:tt)*) => {
        eprintln!($($arg)*);
        let _ = io::stderr().flush();
    };
}

// Define a Python exception for deployment failures
create_exception!(infraweave, DeploymentFailure, PyException);

/// Represents the result of a plan or apply operation.
///
/// CommandResult provides methods to fetch the output of the operation
/// and analyze planned infrastructure changes before actually applying them.
///
/// # Example
///
/// ```python
/// from infraweave import Deployment, S3Bucket
///
/// bucket_module = S3Bucket(version='0.0.11-dev', track="dev")
/// bucket1 = Deployment(name="bucket1", namespace="playground", module=bucket_module, region="us-west-2")
///
/// bucket1.set_variables(bucket_name="my-bucket12347ydfs3", enable_acl=False)
///
/// # Apply example
/// result = bucket1.apply()
/// print(f"Job ID: {result.job_id}")
/// print(f"Apply output: {result.get_output()}")
///
/// # Plan example
/// plan_result = bucket1.plan()
/// print(f"Job ID: {plan_result.job_id}")
/// print(f"Plan output: {plan_result.get_output()}")
///
/// if plan_result.has_destructive_changes():
///     print("Warning: This plan will destroy or replace resources!")
///     destructive = plan_result.get_destructive_changes()
///     for address, action in destructive:
///         print(f"  - {action}: {address}")
///     # Decide whether to proceed with apply
/// ```

#[pyclass(module = "infraweave", skip_from_py_object)]
#[derive(Clone)]
pub struct CommandResult {
    #[pyo3(get)]
    job_id: String,
    #[pyo3(get)]
    environment_id: String,
    #[pyo3(get)]
    deployment_id: String,
    #[pyo3(get)]
    command: String,
    #[pyo3(get)]
    region: String,
    infra_change_record: Option<InfraChangeRecord>,
}

#[pymethods]
impl CommandResult {
    fn __repr__(&self) -> String {
        format!(
            "CommandResult(job_id='{}', command='{}')",
            self.job_id, self.command
        )
    }

    fn get_output(&mut self) -> PyResult<String> {
        match self.fetch_change_record() {
            Ok(record) => Ok(record.plan_std_output),
            Err(e) => Err(PyException::new_err(format!(
                "Failed to fetch output: {}",
                e
            ))),
        }
    }

    fn get_changes(&mut self) -> PyResult<String> {
        match self.fetch_change_record() {
            Ok(record) => match serde_json::to_string_pretty(&record.resource_changes) {
                Ok(as_string) => Ok(as_string),
                Err(e) => Err(PyException::new_err(format!(
                    "Failed to serialize changes: {}",
                    e
                ))),
            },
            Err(e) => Err(PyException::new_err(format!(
                "Failed to fetch changes: {}",
                e
            ))),
        }
    }

    fn has_destructive_changes(&mut self) -> PyResult<bool> {
        match self.fetch_change_record() {
            Ok(record) => Ok(record.resource_changes.iter().any(|change| {
                matches!(
                    change.action.clone(),
                    ResourceAction::Delete | ResourceAction::Replace
                )
            })),
            Err(e) => Err(PyException::new_err(format!(
                "Failed to fetch changes: {}",
                e
            ))),
        }
    }

    fn get_destructive_changes(&mut self) -> PyResult<Vec<(String, String)>> {
        match self.fetch_change_record() {
            Ok(record) => Ok(record
                .resource_changes
                .iter()
                .filter(|change| {
                    matches!(
                        change.action.clone(),
                        ResourceAction::Delete | ResourceAction::Replace
                    )
                })
                .map(|change| (change.address.clone(), change.action.to_string()))
                .collect::<Vec<_>>()),
            Err(e) => Err(PyException::new_err(format!(
                "Failed to fetch changes: {}",
                e
            ))),
        }
    }
}

impl CommandResult {
    fn fetch_change_record(&mut self) -> Result<InfraChangeRecord> {
        if let Some(infra_record) = self.infra_change_record.clone() {
            return Ok(infra_record.clone());
        }
        let rt = Runtime::new().unwrap();
        let handler = rt.block_on(GenericCloudHandler::region(&self.region));

        let change_record = rt.block_on(handler.get_change_record(
            &self.environment_id,
            &self.deployment_id,
            &self.job_id,
            &self.command.to_uppercase(),
        ));
        match change_record {
            Ok(record) => {
                self.infra_change_record = Some(record.clone());
                Ok(record)
            }
            Err(e) => {
                self.infra_change_record = None;
                Err(e)
            }
        }
    }
}

/// Represents a cloud deployment, exposing Python methods to manage infrastructure.
///
/// This class wraps a module or stack resource and provides methods to apply,
/// plan, and destroy deployments. It also supports context-manager protocol
/// for automatic cleanup.
///
/// # Example
///
/// ```python
/// from infraweave import Deployment, S3Bucket
///
/// # Given that `S3Bucket` is a valid module in your platform
/// bucket_module = S3Bucket(
///     version='0.0.11-dev',
///     track="dev"
/// )
///
/// bucket1 = Deployment(
///     name="bucket1",
///     namespace="playground",
///     module=bucket_module,
///     region="us-west-2"
/// )
///
/// with bucket1:
///     bucket1.set_variables(
///         bucket_name="my-bucket12347ydfs3",
///         enable_acl=False
///     )
///     result = bucket1.apply()
///     print(f"Job ID: {result.job_id}")
///     print(f"Changes: {result.changes}")
///     # Run some tests here
///
/// ```
///
#[pyclass(module = "infraweave")]
pub struct Deployment {
    /// Underlying module response for the deployment target
    module: ModuleResp,
    /// Variables to pass into the deployment
    variables: Value,
    /// Flag indicating if the target is a stack
    is_stack: bool,
    /// Name of the deployment
    name: String,
    /// Kubernetes namespace (with Python-specific prefix)
    namespace: String,
    /// Unique deployment identifier (module/stack + name)
    deployment_id: String,
    /// Cloud region for the deployment
    region: String,
    /// Reference string identifying the caller (always "python")
    reference: String,
    /// Information about the last executed deployment operation
    last_deployment: Option<DeploymentResp>,
    /// Whether the last operation resulted in an error
    has_error: bool,
}

#[pymethods]
impl Deployment {
    /// Creates a new Deployment object.
    ///
    /// # Arguments
    /// * `name` - Name for the deployment instance
    /// * `namespace` - Kubernetes namespace (or prefix) to use
    /// * `region` - Cloud region to target
    /// * `module` - Optional Module object for single-resource deployments
    /// * `stack` - Optional Stack object for multi-resource deployments
    ///
    /// Either `module` or `stack` must be provided, but not both.
    #[new]
    #[pyo3(signature = (name, namespace, region, reference="python", module=None, stack=None))]
    fn new(
        name: String,
        namespace: String,
        region: String,
        reference: &str,
        module: Option<Bound<PyAny>>,
        stack: Option<Bound<PyAny>>,
    ) -> PyResult<Self> {
        let reference = reference.to_string();

        match (module, stack) {
            (None, None) => Err(PyException::new_err(
                "Either module or stack must be provided",
            )),
            (Some(_), Some(_)) => Err(PyException::new_err(
                "Only one of module or stack must be provided",
            )),
            (Some(module), None) => {
                let module = extract_pyclass::<Module>(module)?;
                Ok(Deployment {
                    deployment_id: format!("{}/{}", module.module.module, name.clone()),
                    namespace: get_namespace(&namespace),
                    region,
                    name: name.clone(),
                    variables: Value::Null,
                    module: module.module.clone(),
                    is_stack: false,
                    reference,
                    last_deployment: None,
                    has_error: false,
                })
            }
            (None, Some(stack)) => {
                let stack = extract_pyclass::<Stack>(stack)?;
                Ok(Deployment {
                    deployment_id: format!("{}/{}", stack.module.module, name.clone()),
                    namespace: get_namespace(&namespace),
                    region,
                    name,
                    variables: Value::Null,
                    module: stack.module,
                    is_stack: true,
                    reference,
                    last_deployment: None,
                    has_error: false,
                })
            }
        }
    }

    /// Clears all variables for the deployment.
    ///
    /// Resets variables to an empty state. Useful before calling `set_variables`
    /// when you want to replace all variables instead of merging.
    fn clear_variables(&mut self) {
        self.variables = Value::Object(serde_json::Map::new());
    }

    /// Sets variables for the deployment using keyword arguments.
    ///
    /// Converts Python kwargs to JSON, then merges with existing variables.
    /// This allows setting individual variables without removing existing ones.
    #[pyo3(signature = (**kwargs))]
    fn set_variables(&mut self, kwargs: Option<Bound<PyDict>>) -> PyResult<()> {
        if let Some(arguments) = kwargs {
            let py = arguments.py();
            let json_module = py.import("json")?;
            let json_str = json_module
                .call_method1("dumps", (arguments,))?
                .extract::<String>()?;

            let new_value: Value = serde_json::from_str(&json_str)
                .map_err(|e| PyException::new_err(format!("Failed to parse JSON: {}", e)))?;

            // Merge new variables with existing ones
            if let Value::Object(new_map) = new_value {
                if let Value::Object(ref mut existing_map) = self.variables {
                    // Merge new values into existing map
                    for (key, value) in new_map {
                        existing_map.insert(key, value);
                    }
                } else {
                    // If existing variables is not an object, replace with new map
                    self.variables = Value::Object(new_map);
                }
            } else {
                // If new value is not an object, replace entirely
                self.variables = new_value;
            }

            flush_println!(
                "Setting variables for deployment {} in namespace {} to:\n{}",
                self.name,
                self.namespace,
                self.variables
            );
        } else {
            return Err(PyException::new_err("No variables provided"));
        }
        Ok(())
    }

    /// Sets the version for the module deployment.
    ///
    /// # Arguments
    /// * `track` - The release track (e.g., "stable", "dev") to use.
    /// * `version` - The version string to set for the module.
    ///
    /// # Errors
    /// Returns a `PyException` if the deployment is a stack (not a module), or if the specified version does not exist.
    ///
    /// # Example
    /// ```python
    /// deployment.set_module_version("stable", "1.2.3")
    /// ```
    fn set_module_version(&mut self, track: String, version: String) -> PyResult<()> {
        if self.is_stack {
            return Err(PyException::new_err(
                "Cannot set module version for a stack",
            ));
        }
        // Check if the version is valid
        let rt = Runtime::new().unwrap();
        let exists = rt.block_on(verify_version_exists(
            "module",
            &self.module.module,
            &track,
            &version,
        ))?;
        if !exists {
            return Err(PyException::new_err(format!(
                "Module version {} not found for module {}",
                version, self.module.module
            )));
        }

        self.module.version = version;
        Ok(())
    }

    /// Sets the version for the stack deployment.
    ///
    /// # Arguments
    /// * `track` - The release track (e.g., "stable", "dev") to use.
    /// * `version` - The version string to set for the stack.
    ///
    /// # Errors
    /// Returns a `PyException` if the deployment is a module (not a stack), or if the specified version does not exist.
    ///
    /// # Example
    /// ```python
    /// deployment.set_stack_version("dev", "1.6.2-dev")
    /// ```
    fn set_stack_version(&mut self, track: String, version: String) -> PyResult<()> {
        if !self.is_stack {
            return Err(PyException::new_err(
                "Cannot set stack version for a module",
            ));
        }
        // Check if the version is valid
        let rt = Runtime::new().unwrap();
        let exists = rt.block_on(verify_version_exists(
            "stack",
            &self.module.module,
            &track,
            &version,
        ))?;
        if !exists {
            return Err(PyException::new_err(format!(
                "Module version {} not found for module {}",
                version, self.module.module
            )));
        }

        self.module.version = version;
        Ok(())
    }

    /// Applies the deployment, creating or updating infrastructure.
    ///
    /// Returns a CommandResult containing the job ID and changes on success,
    /// or raises DeploymentFailure on error.
    fn apply(&mut self) -> PyResult<CommandResult> {
        flush_println!(
            "Applying {} in namespace {} ({})",
            self.name,
            self.namespace,
            self.region
        );
        let rt = Runtime::new().unwrap();
        let (job_id, status, deployment) = match rt.block_on(run_job("apply", self)) {
            Ok((job_id, status, deployment)) => (job_id, status, deployment),
            Err(e) => {
                self.has_error = true;
                return Err(DeploymentFailure::new_err(format!(
                    "Failed to run apply for {}: {}",
                    self.deployment_id, e
                )));
            }
        };
        if status != "successful" {
            self.has_error = true;
            return Err(DeploymentFailure::new_err(format!(
                "Apply failed with status: {}, error: {}",
                status,
                deployment
                    .as_ref()
                    .map(|d| d.error_text.clone())
                    .unwrap_or_else(|| "No error message".to_string())
            )));
        }
        self.last_deployment = deployment;
        self.has_error = false;
        Ok(CommandResult {
            job_id: job_id.clone(),
            environment_id: self.namespace.clone(),
            deployment_id: self.deployment_id.clone(),
            command: "apply".to_string(),
            region: self.region.clone(),
            infra_change_record: None,
        })
    }

    /// Syncs the deployment state from the server.
    ///
    /// Fetches the current deployment state including outputs and variables
    /// from an existing deployment. Useful for cleanup operations where you
    /// need to reference outputs without running apply first.
    ///
    /// Returns True if the deployment exists and was synced, False if not found.
    fn sync(&mut self) -> PyResult<bool> {
        flush_println!(
            "Syncing {} in namespace {} ({})",
            self.name,
            self.namespace,
            self.region
        );
        let rt = Runtime::new().unwrap();
        let handler = rt.block_on(GenericCloudHandler::region(&self.region));

        match rt.block_on(handler.get_deployment(&self.deployment_id, &self.namespace, false)) {
            Ok(Some(deployment)) => {
                self.last_deployment = Some(deployment);
                self.has_error = false;
                Ok(true)
            }
            Ok(None) => {
                flush_println!("  -> Deployment not found");
                Ok(false)
            }
            Err(e) => Err(PyException::new_err(format!(
                "Failed to sync deployment {}: {}",
                self.deployment_id, e
            ))),
        }
    }

    /// Plans the deployment, showing prospective changes without applying.
    ///
    /// Returns a CommandResult containing the job ID and methods to analyze the plan on success,
    /// or raises DeploymentFailure on error.
    fn plan(&self) -> PyResult<CommandResult> {
        flush_println!(
            "Planning {} in namespace {} ({})",
            self.name,
            self.namespace,
            self.region
        );
        let rt = Runtime::new().unwrap();
        let (job_id, status, deployment) = match rt.block_on(run_job("plan", self)) {
            Ok((job_id, status, deployment)) => (job_id, status, deployment),
            Err(e) => {
                return Err(DeploymentFailure::new_err(format!(
                    "Failed to run plan for {}: {}",
                    self.deployment_id, e
                )));
            }
        };
        if status != "successful" {
            return Err(DeploymentFailure::new_err(format!(
                "Plan failed with status: {}, error: {}",
                status,
                deployment
                    .as_ref()
                    .map(|d| d.error_text.clone())
                    .unwrap_or_else(|| "No error message".to_string())
            )));
        }
        Ok(CommandResult {
            job_id: job_id.clone(),
            environment_id: self.namespace.clone(),
            deployment_id: self.deployment_id.clone(),
            command: "plan".to_string(),
            region: self.region.clone(),
            infra_change_record: None,
        })
    }

    /// Destroys the deployment, tearing down infrastructure.
    ///
    /// Returns the job ID string on success, or raises DeploymentFailure on error.
    fn destroy(&mut self) -> PyResult<String> {
        flush_println!(
            "Destroying {} in namespace {} ({})",
            self.name,
            self.namespace,
            self.region
        );
        let rt = Runtime::new().unwrap();
        let (job_id, status, deployment) = match rt.block_on(run_job("destroy", self)) {
            Ok((job_id, status, deployment)) => (job_id, status, deployment),
            Err(e) => {
                return Err(DeploymentFailure::new_err(format!(
                    "Failed to run destroy for {}: {}",
                    self.deployment_id, e
                )));
            }
        };
        if status != "successful" {
            return Err(DeploymentFailure::new_err(format!(
                "Destroy failed with status: {}, error: {}",
                status,
                deployment
                    .as_ref()
                    .map(|d| d.error_text.clone())
                    .unwrap_or_else(|| "No error message".to_string())
            )));
        }
        self.last_deployment = None;
        self.has_error = false;
        Ok((job_id).to_string())
    }

    /// Gets the deployment ID (e.g., "s3-bucket/my-bucket").
    ///
    /// The deployment ID is the unique identifier for this deployment,
    /// composed of the module/stack name and the deployment name.
    ///
    /// ## Example
    /// ```python
    /// >>> from infraweave import Deployment, S3Bucket
    /// >>> bucket = Deployment(name="my-bucket", namespace="default", module=S3Bucket(...), region="us-west-2")
    /// >>> print(bucket.deployment_id)
    /// 's3-bucket/my-bucket'
    /// ```
    #[getter]
    fn deployment_id(&self) -> &str {
        &self.deployment_id
    }

    /// Gets the deployment name.
    ///
    /// ## Example
    /// ```python
    /// >>> from infraweave import Deployment, S3Bucket
    /// >>> bucket = Deployment(name="my-bucket", namespace="default", module=S3Bucket(...), region="us-west-2")
    /// >>> print(bucket.name)
    /// 'my-bucket'
    /// ```
    #[getter]
    fn name(&self) -> &str {
        &self.name
    }

    /// Returns whether this deployment targets a stack (True) or a module (False).
    ///
    /// ## Example
    /// ```python
    /// >>> deployment.is_stack
    /// False
    /// ```
    #[getter]
    fn is_stack(&self) -> bool {
        self.is_stack
    }

    /// Retrieves the outputs from the last deployment as a Python object.
    ///
    /// ## Example
    /// ```python
    /// >>> from infraweave import Deployment
    /// ...
    /// >>> # (assume `bucket1` has just been applied, and has terraform outputs "bucket_arn" and "tags")
    /// ...
    /// >>> print(bucket1.outputs.bucket_arn)
    /// 'arn:aws:s3:::my-bucket12347ydfs3'
    /// >>> print(bucket1.outputs.tags)
    /// {'Test': 'test-tag123', 'Env': 'test'}
    /// ```
    ///
    /// Returns `None` if no deployment has run yet.
    #[getter]
    fn outputs(&self, py: Python) -> PyResult<Py<PyAny>> {
        match &self.last_deployment {
            Some(deployment) => match &deployment.output {
                serde_json::Value::Object(map) => {
                    let types_mod = py.import("types")?;
                    // Get SimpleNamespace class from Python's types module to create an object
                    // that allows dot-notation access to Terraform outputs (e.g., outputs.bucket_arn)
                    let simple_ns = types_mod.getattr("SimpleNamespace")?;
                    let json_mod = py.import("json")?;
                    let kwargs = PyDict::new(py);
                    for (key, val) in map {
                        if let serde_json::Value::Object(inner) = val {
                            if let Some(field) = inner.get("value") {
                                let val_py =
                                    json_mod.call_method1("loads", (field.to_string(),))?;
                                kwargs.set_item(key, val_py)?;
                            }
                        }
                    }
                    let ns = simple_ns.call((), Some(&kwargs))?;
                    Ok(ns.unbind())
                }
                _ => Ok(py.None()),
            },
            None => Ok(py.None()),
        }
    }

    /// Gets the deployment status (e.g., "successful", "failed", "initiated").
    ///
    /// Returns `None` if no deployment has been synced or applied yet.
    ///
    /// ## Example
    /// ```python
    /// >>> bucket.sync()
    /// >>> print(bucket.status)
    /// 'successful'
    /// ```
    #[getter]
    fn status(&self) -> Option<String> {
        self.last_deployment.as_ref().map(|d| d.status.to_string())
    }

    /// Gets the module/stack version from the last synced or applied deployment.
    ///
    /// Returns `None` if no deployment has been synced or applied yet.
    ///
    /// ## Example
    /// ```python
    /// >>> bucket.sync()
    /// >>> print(bucket.deployed_version)
    /// '1.2.3'
    /// ```
    #[getter]
    fn deployed_version(&self) -> Option<&str> {
        self.last_deployment
            .as_ref()
            .map(|d| d.module_version.as_str())
    }

    /// Gets the module/stack track from the last synced or applied deployment.
    ///
    /// Returns `None` if no deployment has been synced or applied yet.
    ///
    /// ## Example
    /// ```python
    /// >>> bucket.sync()
    /// >>> print(bucket.deployed_track)
    /// 'stable'
    /// ```
    #[getter]
    fn deployed_track(&self) -> Option<&str> {
        self.last_deployment
            .as_ref()
            .map(|d| d.module_track.as_str())
    }

    /// Checks if the deployment was successful.
    ///
    /// Returns True if the deployment status is "successful", False otherwise.
    /// Returns False if no deployment has been synced or applied yet.
    ///
    /// ## Example
    /// ```python
    /// >>> if bucket.sync() and bucket.is_successful():
    /// ...     print("Already deployed!")
    /// ```
    fn is_successful(&self) -> bool {
        self.last_deployment
            .as_ref()
            .map(|d| d.status == DeploymentStatus::Successful)
            .unwrap_or(false)
    }

    /// Checks if the pending variables or module version differ from the last deployed state.
    ///
    /// Compares the variables set via `set_variables()` (after camelCase conversion) with
    /// the variables stored in the last synced/applied deployment. Also checks if the
    /// module/stack version has changed.
    ///
    /// Returns `True` if there are pending changes that require a new `apply()`.
    /// Returns `False` if:
    /// - No deployment has been synced yet (no baseline to compare against)
    /// - Variables and version match the deployed state
    ///
    /// ## Example
    /// ```python
    /// >>> bucket.set_variables(bucket_name="new-name")
    /// >>> if bucket.sync() and bucket.is_successful():
    /// ...     if bucket.has_pending_changes():
    /// ...         bucket.apply()  # Variables changed — re-apply
    /// ...     else:
    /// ...         print("No changes, skipping apply")
    /// ```
    fn has_pending_changes(&self) -> bool {
        let deployed = match &self.last_deployment {
            Some(d) => d,
            None => return false, // Nothing deployed yet — can't compare
        };

        // Check if module/stack version changed
        if deployed.module_version != self.module.version {
            return true;
        }

        // Compare variables in camelCase space. Both sides go through the same
        // deterministic get_variable_mapping(), so lossy snake↔camel roundtrips
        // are irrelevant — we only care whether the canonical forms differ.
        if self.variables.is_null() {
            return deployed.variables != Value::Null
                && deployed.variables != Value::Object(serde_json::Map::new());
        }

        let pending = get_variable_mapping(self.is_stack, &self.variables);
        let deployed_vars = get_variable_mapping(self.is_stack, &deployed.variables);
        pending != deployed_vars
    }

    /// Enter the context manager block (`with Deployment(...) as d:`).
    fn __enter__(slf: PyRefMut<Self>) -> PyResult<PyRefMut<Self>> {
        Ok(slf)
    }

    /// Exit the context manager, automatically destroying or cleaning up.
    fn __exit__(
        mut slf: PyRefMut<Self>,
        _exc_type: Option<Py<PyAny>>,
        _exc_value: Option<Py<PyAny>>,
        _traceback: Option<Py<PyAny>>,
    ) -> PyResult<bool> {
        // If a deployment was run or an error occurred, destroy it
        if slf.last_deployment.is_some() || slf.has_error {
            if let Err(e) = slf.destroy() {
                flush_eprintln!("Automatic {}.destroy() failed: {}", slf.name, e);
            }
        }
        Ok(false)
    }
}

/// Normalizes a namespace string by prefixing with `python/` if no slash present.
pub fn get_namespace(namespace_arg: &str) -> String {
    if !namespace_arg.contains('/') {
        format!("python/{}", namespace_arg)
    } else {
        namespace_arg.to_string()
    }
}

/// Internal helper to drive a deployment job to completion.
///
/// Repeatedly polls `is_deployment_in_progress` every 10 seconds until done.
/// Returns (job_id, status, deployment_resp, changes_output)
async fn run_job(
    command: &str,
    deployment: &Deployment,
) -> Result<(String, String, Option<DeploymentResp>), anyhow::Error> {
    let handler = &GenericCloudHandler::region(&deployment.region).await;
    let result = match command {
        "destroy" => {
            destroy_infra(
                handler,
                &deployment.deployment_id,
                &deployment.namespace,
                ExtraData::None,
                None,
                vec![],
            )
            .await
        }
        "apply" => plan_or_apply_deployment(command, deployment).await,
        "plan" => plan_or_apply_deployment(command, deployment).await,
        _ => return Err(anyhow::anyhow!("Invalid command: {}", command)),
    };
    let job_id = match result {
        Ok(job_id) => job_id,
        Err(e) => {
            return Err(anyhow::anyhow!("{}", e));
        }
    };

    let final_status: String;
    let deployment_result: Option<DeploymentResp>;

    loop {
        let (in_progress, deployment_job_result) = if command == "plan" {
            let (in_progress, _job_id, deployment) = is_deployment_plan_in_progress(
                handler,
                &deployment.deployment_id,
                &deployment.namespace,
                &job_id,
            )
            .await;
            (in_progress, deployment)
        } else {
            let (in_progress, _, _status, deployment) = is_deployment_in_progress(
                handler,
                &deployment.deployment_id,
                &deployment.namespace,
                false,
                true,
            )
            .await;
            (in_progress, deployment)
        };

        if !in_progress {
            let status = match &deployment_job_result {
                Some(deployment_job_result) => deployment_job_result.status.to_string(),
                None => "unknown".to_string(),
            };
            flush_println!(
                "Finished {} with status {}! (job_id: {})\n{}",
                command,
                status,
                job_id,
                deployment_job_result
                    .as_ref()
                    .map(|d| d.error_text.clone())
                    .unwrap_or_else(|| "No error_text".to_string())
            );
            final_status = status.to_string();
            deployment_result = deployment_job_result;
            break;
        }
        thread::sleep(Duration::from_secs(10));
    }

    Ok((job_id, final_status, deployment_result))
}

/// Shared logic for `plan` and `apply` commands: constructs the deployment spec
/// and invokes `run_claim` on the cloud handler.
async fn plan_or_apply_deployment(
    command: &str,
    deployment: &Deployment,
) -> Result<String, anyhow::Error> {
    let variable_mapping = get_variable_mapping(deployment.is_stack, &deployment.variables);
    let variables_yaml_mapping = match serde_yaml::to_value(&variable_mapping)
        .map_err(|e| anyhow::anyhow!("Failed to serialize variables: {}", e))?
    {
        serde_yaml::Value::Mapping(map) => map,
        _ => {
            return Err(anyhow::anyhow!(
                "Expected variables to serialize as a mapping"
            ))
        }
    };

    let deployment_spec = DeploymentSpec {
        module_version: if deployment.is_stack {
            None
        } else {
            Some(deployment.module.version.clone())
        },
        stack_version: if deployment.is_stack {
            Some(deployment.module.version.clone())
        } else {
            None
        },
        region: deployment.region.clone(),
        reference: Some(deployment.reference.clone()),
        variables: variables_yaml_mapping,
        dependencies: None,
        drift_detection: None,
    };

    let deployment_manifest = DeploymentManifest {
        api_version: "infraweave.io/v1".to_string(),
        metadata: DeploymentMetadata {
            name: deployment.name.clone(),
            namespace: Some(deployment.namespace.clone()),
            labels: None,
            annotations: None,
        },
        kind: deployment.module.module_name.clone(),
        spec: deployment_spec,
    };

    let deployment_yaml = serde_yaml::to_value(&deployment_manifest).unwrap();
    info!(
        "Running equivalent {} of deployment YAML: {}",
        command,
        serde_yaml::to_string(&deployment_yaml).unwrap()
    );

    let (job_id, _deployment_id) = match run_claim(
        &GenericCloudHandler::region(&deployment.region).await,
        &deployment_yaml,
        &deployment.namespace,
        command,
        vec![],
        ExtraData::None,
        &deployment.reference,
    )
    .await
    {
        Ok((job_id, deployment_id, _)) => (job_id, deployment_id),
        Err(e) => {
            return Err(anyhow::anyhow!(e));
        }
    };
    info!(
        "Deployment id: {}, namespace: {}, job id: {}",
        deployment.deployment_id, deployment.namespace, job_id
    );

    Ok(job_id)
}

/// Extracts a `#[pyclass]` value from a Python object, unwrapping a `.module`
/// attribute first if the object is a dynamic wrapper (see `python.rs`).
fn extract_pyclass<T: pyo3::PyClass + Clone>(obj: Bound<PyAny>) -> PyResult<T> {
    let target = obj.getattr("module").unwrap_or(obj);
    // `?` converts PyO3's `PyClassGuardError` into `PyErr`.
    let inner = target.extract::<PyRef<T>>()?;
    Ok((*inner).clone())
}

async fn verify_version_exists(
    module_type: &str,
    name: &str,
    track: &str,
    version: &str,
) -> PyResult<bool> {
    let handler = GenericCloudHandler::default().await;
    let result = match module_type {
        "module" => handler.get_module_version(name, track, version).await,
        "stack" => handler.get_stack_version(name, track, version).await,
        _ => {
            return Err(pyo3::exceptions::PyValueError::new_err(format!(
                "Invalid module type: {}",
                module_type
            )))
        }
    }
    .map_err(|e| PyException::new_err(format!("Error trying to get module version: {}", e)))?;
    Ok(result.is_some())
}
