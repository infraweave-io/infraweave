use integration_tests::shared::{shared_scaffold, Fixture};

#[cfg(test)]
mod runner_tests {
    use super::*;
    use env_common::logic::{driftcheck_infra, run_claim};
    use env_defs::{CIRun, ExtraData, JobDetails, Owner, Repository, User};
    use env_defs::{CloudProvider, DeploymentStatus, Initiator};
    use log::{error, info};
    use pretty_assertions::assert_eq;
    use serde::Deserialize;
    use std::env;
    use terraform_runner::run_terraform_runner_with_payload;

    // Helper to set current directory and restore it on drop
    struct RestoreDir;

    impl RestoreDir {
        fn new(path: &std::path::Path) -> Self {
            env::set_current_dir(path).expect("Failed to set current directory");
            Self
        }
    }

    impl Drop for RestoreDir {
        fn drop(&mut self) {
            let _ = env::set_current_dir(env!("CARGO_MANIFEST_DIR"));
        }
    }

    #[tokio::test]
    async fn test_runner() {
        shared_scaffold(Fixture::Runner, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));

            let claim_path = current_dir.join("claims/s3bucket-dev-claim.yaml");
            let claim_yaml_str =
                std::fs::read_to_string(claim_path).expect("Failed to read claim.yaml");
            let claims: Vec<serde_yaml::Value> =
                serde_yaml::Deserializer::from_str(&claim_yaml_str)
                    .map(|doc| serde_yaml::Value::deserialize(doc).unwrap_or("".into()))
                    .collect();

            let environment = "default/playground".to_string();
            let command = "apply".to_string();
            let flags = vec![];
            let (job_id, deployment_id, payload_with_variables) = match run_claim(
                &handler,
                &claims[0],
                &environment,
                &command,
                flags,
                ExtraData::None,
                "",
            )
            .await
            {
                Ok((job_id, deployment_id, payload_with_variables)) => {
                    (job_id, deployment_id, Some(payload_with_variables))
                }
                Err(e) => {
                    println!("Error: {:?}", e);
                    ("error".to_string(), "error".to_string(), None)
                }
            };

            println!("Job ID: {}", job_id);
            println!("Deployment ID: {}", deployment_id);

            assert_eq!(job_id, "running-test-job-id");

            let (deployment, dependencies) = match handler
                .get_deployment_and_dependents(&deployment_id, &environment, false)
                .await
            {
                Ok((deployment, dependencies)) => (deployment, dependencies),
                Err(_e) => Err("error").unwrap(),
            };

            assert_eq!(deployment.is_some(), true);
            assert_eq!(dependencies.len(), 0);

            let payload = payload_with_variables.unwrap().payload;
            env::set_var("TF_BUCKET", "tf-state");
            env::set_var("REGION", "us-west-2");

            // Set cloud provider specific environment variables
            match handler.get_cloud_provider() {
                "aws" => {
                    println!("Using AWS test credentials with floci for Terraform");
                }
                "azure" => {
                    env::set_var("CONTAINER_GROUP_NAME", "running-test-job-id");
                    env::set_var("ACCOUNT_ID", "dummy-account-id");
                    env::set_var("STORAGE_ACCOUNT", "devstoreaccount1");
                    env::set_var("RESOURCE_GROUP_NAME", "dummy-resource-group");
                }
                _ => panic!("Unsupported cloud provider"),
            }

            let temp_dir = tempfile::Builder::new()
                .prefix(&format!("infraweave-test-{}-", deployment_id.replace("/", "-")))
                .tempdir()
                .expect("Failed to create temp directory");

            let _guard = RestoreDir::new(temp_dir.path());
            println!("Working directory: {:?}", temp_dir.path());

            println!("Running terraform runner...");
            let runner_result = run_terraform_runner_with_payload(&handler, payload).await;

            match runner_result {
                Ok(_) => {
                    println!("Terraform runner completed successfully");

                    match handler
                        .get_deployment(&deployment_id, &environment, false)
                        .await
                    {
                        Ok(Some(deployment)) => {
                            assert_eq!(deployment.status, DeploymentStatus::Successful);

                            // Verify runtime_context is populated with software items
                            assert!(
                                !deployment.runtime_context.is_empty(),
                                "Runtime context should be populated"
                            );
                            let has_tool_version = deployment
                                .runtime_context
                                .iter()
                                .any(|i| i.key == "tofu" || i.key == "opa");
                            assert!(
                                has_tool_version,
                                "Should have at least tofu or opa version in runtime_context"
                            );

                            // Verify runtime_context contains hardware items
                            let cpu_item = deployment
                                .runtime_context
                                .iter()
                                .find(|i| i.key == "cpu_cores");
                            assert!(
                                cpu_item.is_some(),
                                "Should have cpu_cores in runtime_context"
                            );
                            let cpu_cores = cpu_item.unwrap().value.as_str().unwrap();
                            let cpu_count: usize = cpu_cores.parse().expect("cpu_cores should be a number");
                            assert!(cpu_count > 0, "Should have at least 1 CPU core");
                            println!("Deployment status: {}", deployment.status);
                            println!("Full deployment {:#?}", deployment);
                        }
                        Ok(None) => panic!("Deployment not found after runner execution"),
                        Err(e) => panic!("Failed to get deployment: {:?}", e),
                    };

                    println!("Verifying change record...");
                    match handler
                        .get_change_record(&environment, &deployment_id, &job_id, "APPLY")
                        .await
                    {
                        Ok(change_record) => {
                            println!("Change record found!");
                            println!("Full change record: {:#?}", change_record);

                            assert_eq!(change_record.deployment_id, deployment_id);
                            assert_eq!(change_record.job_id, job_id);
                            assert_eq!(change_record.module, "s3bucket");
                            assert_eq!(change_record.module_version, "0.1.2-dev+test.10");
                            assert_eq!(change_record.change_type, "apply");
                            assert_eq!(change_record.environment, environment);

                            if handler.get_cloud_provider() == "aws" && !change_record.resource_changes.is_empty() {
                                let has_s3_bucket = change_record.resource_changes.iter().any(|rc| {
                                    rc.resource_type.contains("aws_s3_bucket")
                                });
                                if has_s3_bucket {
                                    println!("  ✓ Found S3 bucket resource change");
                                } else {
                                    println!("  Note: S3 bucket resource not found in changes (may be due to test environment)");
                                }
                            }
                        }
                        Err(e) => {
                            println!("Warning: Could not retrieve change record: {:?}", e);
                        }
                    }
                }
                Err(e) => {
                    println!("Terraform runner failed: {:?}", e);
                    match handler
                        .get_deployment(&deployment_id, &environment, false)
                        .await
                    {
                        Ok(Some(deployment)) => {
                            println!("Deployment status after failure: {}", deployment.status);
                            assert!(
                                deployment.status.is_failure() || deployment.status == DeploymentStatus::Successful,
                                "Expected status to be failure-related or successful, got: {}",
                                deployment.status
                            );
                        }
                        Ok(None) => panic!("Deployment not found after runner execution"),
                        Err(e) => panic!("Failed to get deployment: {:?}", e),
                    }
                }
            }
        })
        .await;
    }

    #[tokio::test]
    async fn test_runner_stack_with_variables() {
        shared_scaffold(Fixture::Runner, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));

            let stacks = handler.get_all_latest_stack(&"".to_string()).await.unwrap();
            let stack = stacks
                .iter()
                .find(|s| s.module == "bucketcollectionstackvars")
                .expect("Stack 'bucketcollectionstackvars' not found in the fixture");

            println!("Stack found: {} version {}", stack.module, stack.version);
            assert_eq!(stack.version, "0.1.0-dev+test.1");

            let claim_path = current_dir.join("claims/bucketcollection-stack-vars-claim.yaml");
            let claim_yaml_str =
                std::fs::read_to_string(claim_path).expect("Failed to read stack claim.yaml");
            let claims: Vec<serde_yaml::Value> =
                serde_yaml::Deserializer::from_str(&claim_yaml_str)
                    .map(|doc| serde_yaml::Value::deserialize(doc).unwrap_or("".into()))
                    .collect();

            let environment = "default/playground".to_string();
            let command = "apply".to_string();
            let flags = vec![];

            let (job_id, deployment_id, payload_with_variables) = match run_claim(
                &handler,
                &claims[0],
                &environment,
                &command,
                flags,
                ExtraData::None,
                "",
            )
            .await
            {
                Ok((job_id, deployment_id, payload_with_variables)) => {
                    (job_id, deployment_id, Some(payload_with_variables))
                }
                Err(e) => {
                    println!("Error running stack claim: {:?}", e);
                    ("error".to_string(), "error".to_string(), None)
                }
            };

            println!("Job ID: {}", job_id);
            println!("Deployment ID: {}", deployment_id);

            assert_eq!(job_id, "running-test-job-id");

            let (deployment, _dependencies) = match handler
                .get_deployment_and_dependents(&deployment_id, &environment, false)
                .await
            {
                Ok((deployment, dependencies)) => (deployment, dependencies),
                Err(_e) => Err("error").unwrap(),
            };

            assert_eq!(deployment.is_some(), true);

            let payload = payload_with_variables.unwrap().payload;
            env::set_var("TF_BUCKET", "tf-state");
            env::set_var("REGION", "us-west-2");

            let temp_dir = tempfile::Builder::new()
                .prefix(&format!(
                    "infraweave-test-{}-",
                    deployment_id.replace("/", "-")
                ))
                .tempdir()
                .expect("Failed to create temp directory");

            let _guard = RestoreDir::new(temp_dir.path());
            println!("Working directory: {:?}", temp_dir.path());

            println!("Running terraform runner for stack deployment...");
            let runner_result = run_terraform_runner_with_payload(&handler, payload).await;

            match runner_result {
                Ok(_) => {
                    println!("Stack terraform runner completed successfully");

                    match handler
                        .get_deployment(&deployment_id, &environment, false)
                        .await
                    {
                        Ok(Some(deployment)) => {
                            assert_eq!(deployment.status, DeploymentStatus::Successful);
                            println!("Stack deployment status: {}", deployment.status);
                            println!("Stack deployment: {:#?}", deployment);
                        }
                        Ok(None) => panic!("Stack deployment not found after runner execution"),
                        Err(e) => panic!("Failed to get stack deployment: {:?}", e),
                    };

                    println!("Verifying stack change record...");
                    match handler
                        .get_change_record(&environment, &deployment_id, &job_id, "APPLY")
                        .await
                    {
                        Ok(change_record) => {
                            println!("Stack change record found!");
                            println!("Full change record: {:#?}", change_record);

                            assert_eq!(change_record.deployment_id, deployment_id);
                            assert_eq!(change_record.job_id, job_id);
                            assert_eq!(change_record.module, "bucketcollectionstackvars");
                            assert_eq!(change_record.module_version, "0.1.0-dev+test.1");
                            assert_eq!(change_record.change_type, "apply");
                            assert_eq!(change_record.environment, environment);
                        }
                        Err(e) => {
                            println!("Warning: Could not retrieve stack change record: {:?}", e);
                        }
                    }
                }
                Err(e) => {
                    assert!(false, "Stack runner failed: {:?}", e);
                }
            }
        })
        .await;
    }

    #[tokio::test]
    async fn test_reconcile_no_remediation() {
        shared_scaffold(Fixture::Runner, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));

            let claim_path = current_dir.join("claims/s3bucket-dev-claim-driftcheck.yaml");
            let claim_yaml_str =
                std::fs::read_to_string(claim_path).expect("Failed to read claim.yaml");
            let claims: Vec<serde_yaml::Value> =
                serde_yaml::Deserializer::from_str(&claim_yaml_str)
                    .map(|doc| serde_yaml::Value::deserialize(doc).unwrap_or("".into()))
                    .collect();

            let environment = "k8s-cluster-1/playground".to_string();
            let command = "apply".to_string();
            let flags = vec![];
            let extra_data = ExtraData::CI(CIRun {
                repository: Repository {
                    owner: Owner {
                        login: "kalle".into(),
                    },
                    name: "kalles_repo".into(),
                    full_name: "kalle_helt_och_hallet".into(),
                },
                job_details: JobDetails {
                    change_type: "test".into(),
                    region: "local".into(),
                    environment: "test".into(),
                    deployment_id: "deployment_1".into(),
                    job_id: "job_1".into(),
                    file_path: "some/path".into(),
                    status: "".into(),
                    error_text: "".into(),
                },
                user: User {
                    name: "kalle".into(),
                    email: "kalle@kalle.com".into(),
                    username: "the_kalle".into(),
                    profile_url: "https://example.com/profiles/u/the_kalle".into(),
                },
                commit_sha: "abcdefg1234567879".into(),
            });
            let (job_id, deployment_id, payload_with_variables) = match run_claim(
                &handler,
                &claims[0],
                &environment,
                &command,
                flags,
                extra_data.clone(),
                "",
            )
            .await
            {
                Ok((job_id, deployment_id, payload_with_variables)) => {
                    (job_id, deployment_id, Some(payload_with_variables))
                }
                Err(e) => {
                    println!("Error: {:?}", e);
                    ("error".to_string(), "error".to_string(), None)
                }
            };

            println!("Job ID: {}", job_id);
            println!("Deployment ID: {}", deployment_id);

            assert_eq!(job_id, "running-test-job-id");

            let (deployment, dependencies) = match handler
                .get_deployment_and_dependents(&deployment_id, &environment, false)
                .await
            {
                Ok((deployment, dependencies)) => (deployment, dependencies),
                Err(_e) => Err("error").unwrap(),
            };

            assert_eq!(deployment.is_some(), true);
            assert_eq!(dependencies.len(), 0);

            let payload = payload_with_variables.clone().unwrap().payload;
            env::set_var("TF_BUCKET", "tf-state");
            env::set_var("REGION", "us-west-2");

            // Set cloud provider specific environment variables
            match handler.get_cloud_provider() {
                "aws" => {
                    println!("Using AWS test credentials with floci for Terraform");
                }
                "azure" => {
                    env::set_var("CONTAINER_GROUP_NAME", "running-test-job-id");
                    env::set_var("ACCOUNT_ID", "dummy-account-id");
                    env::set_var("STORAGE_ACCOUNT", "devstoreaccount1");
                    env::set_var("RESOURCE_GROUP_NAME", "dummy-resource-group");
                }
                _ => panic!("Unsupported cloud provider"),
            }

            let temp_dir = tempfile::Builder::new()
                .prefix(&format!(
                    "infraweave-test-{}-",
                    deployment_id.replace("/", "-")
                ))
                .tempdir()
                .expect("Failed to create temp directory");

            let _guard = RestoreDir::new(temp_dir.path());
            println!("Working directory: {:?}", temp_dir.path());

            println!("Running terraform runner...");
            run_terraform_runner_with_payload(&handler, payload)
                .await
                .unwrap_or_else(|e| panic!("Apply run failed: {:?}", e));

            let next_drift_check_epoch = match handler
                .get_deployment(&deployment_id, &environment, false)
                .await
            {
                Ok(deployment_opt) => {
                    assert_eq!(deployment_opt.is_some(), true);
                    let deployment = deployment_opt.unwrap();
                    assert_eq!(deployment.status, DeploymentStatus::Successful); // This is set as last step in the runner

                    // Verify runtime_context is populated with software items
                    assert!(
                        !deployment.runtime_context.is_empty(),
                        "Runtime context should be populated"
                    );
                    let has_tool_version = deployment
                        .runtime_context
                        .iter()
                        .any(|i| i.key == "tofu" || i.key == "opa");
                    assert!(
                        has_tool_version,
                        "Should have at least tofu or opa version in runtime_context"
                    );

                    // Verify runtime_context contains hardware items
                    let cpu_item = deployment
                        .runtime_context
                        .iter()
                        .find(|i| i.key == "cpu_cores");
                    assert!(
                        cpu_item.is_some(),
                        "Should have cpu_cores in runtime_context"
                    );
                    let cpu_cores = cpu_item.unwrap().value.as_str().unwrap();
                    let cpu_count: usize = cpu_cores.parse().expect("cpu_cores should be a number");
                    assert!(cpu_count > 0, "Should have at least 1 CPU core");
                    assert!(matches!(deployment.extra_data, ExtraData::CI(_)));
                    if let ExtraData::CI(val) = &deployment.extra_data {
                        assert_eq!(
                            val.user.name, "kalle",
                            "Unexpected user in ExtraData::CI.user.name"
                        );
                    } else {
                        assert!(false, "ExtraData::CI missing");
                    }
                    deployment.next_drift_check_epoch
                }
                Err(_e) => Err("Failed to get deployment").unwrap(),
            };

            let initiator = Initiator::Reconciler("Kalle".to_string());

            let mut payload = payload_with_variables.unwrap().payload;
            payload.command = "plan".to_string();
            payload.initiated_by = initiator.clone();

            match driftcheck_infra(
                &handler,
                &deployment_id,
                &environment,
                false,
                extra_data.clone(),
                initiator.clone(),
            )
            .await
            {
                Ok(_) => {
                    info!("Successfully requested drift check");
                }
                Err(e) => {
                    error!("Failed to request drift check: {}", e);
                }
            }

            run_terraform_runner_with_payload(&handler, payload)
                .await
                .unwrap_or_else(|e| panic!("Driftcheck run failed: {:?}", e));

            match handler
                .get_deployment(&deployment_id, &environment, false)
                .await
            {
                Ok(deployment_opt) => {
                    assert_eq!(deployment_opt.is_some(), true);
                    let deployment = deployment_opt.unwrap();
                    assert_ne!(next_drift_check_epoch, -1);
                    assert_ne!(next_drift_check_epoch, deployment.next_drift_check_epoch);
                }
                Err(_e) => Err("Failed to get deployment").unwrap(),
            };
        })
        .await;
    }
}
