use crate::to_camel_case;
use env_defs::{DeploymentResp, ModuleExample, ModuleResp, ModuleSpec};

pub fn generate_module_example_deployment(
    module: &ModuleSpec,
    module_example: &ModuleExample,
) -> serde_yaml::Value {
    let mut manifest: serde_yaml::Value = serde_yaml::from_str(&format!(
        r#"
apiVersion: infraweave.io/v1
kind: {}
metadata:
  name: {}
  # namespace: infraweave_cli
spec:
  moduleVersion: {}
"#,
        module.module_name,
        module_example.name,
        module.version.as_ref().unwrap(),
    ))
    .unwrap();

    manifest["spec"]["variables"] = serde_yaml::to_value(module_example.variables.clone()).unwrap();

    manifest
}

pub fn generate_deployment_claim(deployment: &DeploymentResp, module: &ModuleResp) -> String {
    let variables = match &deployment.module_type.as_str() {
        &"stack" => {
            // Stored stack variables are flat (`parent__child`), claims nest them in camelCase
            let mut vars = serde_json::Map::new();
            for (key, value) in deployment.variables.as_object().unwrap().iter() {
                match key.split_once("__") {
                    Some((parent, child)) => {
                        vars.entry(to_camel_case(parent))
                            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
                            .as_object_mut()
                            .unwrap()
                            .insert(to_camel_case(child), value.clone());
                    }
                    None => {
                        vars.insert(to_camel_case(key), value.clone());
                    }
                }
            }
            serde_json::Value::Object(vars)
        }
        &"module" => {
            let mut vars = serde_json::Map::new();
            for (key, value) in deployment.variables.as_object().unwrap().iter() {
                vars.insert(to_camel_case(key), value.clone());
            }
            let vars = serde_json::Value::Object(vars);
            vars
        }
        _ => panic!("Unsupported module type: {}", deployment.module_type),
    };

    // Only include namespace if it's not "default"
    let namespace_line = if deployment.environment != "default" {
        format!("  namespace: {}\n", deployment.environment)
    } else {
        String::new()
    };

    // Only include drift detection if it's enabled
    let drift_detection_section = if deployment.drift_detection.enabled {
        let mut drift_lines = vec![
            "  driftDetection:".to_string(),
            "    enabled: true".to_string(),
            format!("    interval: {}", deployment.drift_detection.interval),
        ];
        if deployment.drift_detection.auto_remediate {
            drift_lines.push("    autoRemediate: true".to_string());
        }
        if !deployment.drift_detection.webhooks.is_empty() {
            drift_lines.push("    webhooks:".to_string());
            for webhook in &deployment.drift_detection.webhooks {
                if let Some(url) = &webhook.url {
                    drift_lines.push(format!("      - url: {}", url));
                }
            }
        }
        drift_lines.join("\n") + "\n"
    } else {
        String::new()
    };

    format!(
        r#"
apiVersion: infraweave.io/v1
kind: {}
metadata:
  name: {}
{}spec:
  {}
  region: {}
{}  variables:
{}
"#,
        module.module_name,
        deployment.deployment_id.split("/").last().unwrap(),
        namespace_line,
        if module.module_type == "stack" {
            format!("stackVersion: {}", &module.version)
        } else {
            format!("moduleVersion: {}", &module.version)
        },
        deployment.region,
        drift_detection_section,
        serde_yaml::to_string(&variables)
            .unwrap()
            .trim_start_matches("---\n")
            .lines()
            .map(|line| format!("    {}", line))
            .collect::<Vec<String>>()
            .join("\n"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use env_defs::{DriftDetection, Webhook};
    use serde_json::json;

    #[test]
    fn test_generate_deployment_claim_stack_variables_roundtrip() {
        let stored = json!({
            "bucket1a__bucket_name": "b1",
            "bucket1a__tags": {"Owner": "x"},
            "bucket2__enable_versioning": true,
            "stack__some_input": "s",
            "aws_region": "eu-west-1"
        });
        let deployment: DeploymentResp = serde_json::from_value(json!({
            "epoch": 0, "deployment_id": "infraweave/my-stack", "status": "successful", "job_id": "",
            "environment": "playground", "project_id": "", "region": "eu-west-1", "module": "mystack",
            "module_version": "0.1.0", "module_type": "stack", "module_track": "dev",
            "drift_detection": {"enabled": false, "interval": "1h", "auto_remediate": false, "webhooks": []},
            "next_drift_check_epoch": 0, "has_drifted": 0, "variables": stored, "output": null,
            "policy_results": [], "error_text": "", "deleted": 0, "dependencies": [], "initiated_by": "",
            "cpu": "", "memory": "", "reference": "", "tf_resources": null
        })).unwrap();
        let module = ModuleResp {
            module_name: "MyStack".into(),
            module_type: "stack".into(),
            version: "0.1.0".into(),
            ..Default::default()
        };
        let claim = generate_deployment_claim(&deployment, &module);
        let y: serde_yaml::Value = serde_yaml::from_str(&claim).unwrap();
        let provided = serde_json::to_value(&y["spec"]["variables"]).unwrap();
        for k in provided.as_object().unwrap().keys() {
            assert_eq!(k, &crate::to_camel_case(k), "casing check would reject {k}");
        }
        let flat = crate::flatten_and_convert_first_level_keys_to_snake_case(&provided, "", vec![]);
        assert_eq!(flat, stored);
    }

    #[test]
    fn test_generate_deployment_claim_with_drift_detection_enabled() {
        // Given
        let mut deployment = create_test_module_deployment();
        deployment.drift_detection = DriftDetection {
            enabled: true,
            interval: "1h".to_string(),
            auto_remediate: true,
            webhooks: vec![Webhook {
                url: Some("https://example.com/webhook".to_string()),
            }],
        };
        let module = create_test_module();

        // When
        let result = generate_deployment_claim(&deployment, &module);

        // Then
        let result_yaml: serde_yaml::Value = serde_yaml::from_str(&result).unwrap();
        let expected_yaml: serde_yaml::Value = serde_yaml::from_str(
            r#"
apiVersion: infraweave.io/v1
kind: GenericModule
metadata:
  name: my-module
  namespace: github-acme-corp-platform-team-dev-aws/default
spec:
  moduleVersion: 0.1.0-dev+54d271f068f9419a681d17702f63a45e8d6d3dbb
  region: us-west-2
  driftDetection:
    enabled: true
    interval: 1h
    autoRemediate: true
    webhooks:
      - url: https://example.com/webhook
  variables:
    addonsPath: "./basic-stack/helm"
    certManagerVersion: 1.19.1
    clusterName: test-cluster
    clusterVersion: "1.33"
    efsCsiDriverVersion: 3.2.5
    externalSecretsVersion: 0.19.2
    githubRepoUrl: "https://github.com/acme-corp/platform-team-dev-aws"
    istioVersion: 1.28.0
    tags:
      owner: PlatformTeam
    vpcName: test-vpc
"#,
        )
        .unwrap();
        assert_eq!(result_yaml, expected_yaml);
    }

    #[test]
    fn test_generate_deployment_claim_with_drift_detection_minimal() {
        // Given
        let mut deployment = create_test_module_deployment();
        deployment.drift_detection = DriftDetection {
            enabled: true,
            interval: "30m".to_string(),
            auto_remediate: false,
            webhooks: vec![],
        };
        let module = create_test_module();

        // When
        let result = generate_deployment_claim(&deployment, &module);

        // Then
        let result_yaml: serde_yaml::Value = serde_yaml::from_str(&result).unwrap();
        let expected_yaml: serde_yaml::Value = serde_yaml::from_str(
            r#"
apiVersion: infraweave.io/v1
kind: GenericModule
metadata:
  name: my-module
  namespace: github-acme-corp-platform-team-dev-aws/default
spec:
  moduleVersion: 0.1.0-dev+54d271f068f9419a681d17702f63a45e8d6d3dbb
  region: us-west-2
  driftDetection:
    enabled: true
    interval: 30m
  variables:
    addonsPath: "./basic-stack/helm"
    certManagerVersion: 1.19.1
    clusterName: test-cluster
    clusterVersion: "1.33"
    efsCsiDriverVersion: 3.2.5
    externalSecretsVersion: 0.19.2
    githubRepoUrl: "https://github.com/acme-corp/platform-team-dev-aws"
    istioVersion: 1.28.0
    tags:
      owner: PlatformTeam
    vpcName: test-vpc
"#,
        )
        .unwrap();
        assert_eq!(result_yaml, expected_yaml);
    }

    fn create_test_module_deployment() -> DeploymentResp {
        serde_json::from_value(json!({
            "epoch": 0, "deployment_id": "github-acme-corp-platform-team-dev-aws/default/my-module",
            "status": "successful", "job_id": "test-job-id",
            "environment": "github-acme-corp-platform-team-dev-aws/default", "project_id": "test-project",
            "region": "us-west-2", "module": "GenericModule",
            "module_version": "0.1.0-dev+54d271f068f9419a681d17702f63a45e8d6d3dbb",
            "module_type": "module", "module_track": "test",
            "drift_detection": {"enabled": false, "interval": "24h", "auto_remediate": false, "webhooks": []},
            "next_drift_check_epoch": 0, "has_drifted": 0,
            "variables": {
                "efs_csi_driver_version": "3.2.5",
                "addons_path": "./basic-stack/helm",
                "cluster_version": "1.33",
                "external_secrets_version": "0.19.2",
                "cert_manager_version": "1.19.1",
                "github_repo_url": "https://github.com/acme-corp/platform-team-dev-aws",
                "cluster_name": "test-cluster",
                "istio_version": "1.28.0",
                "vpc_name": "test-vpc",
                "tags": {
                    "owner": "PlatformTeam"
                }
            },
            "output": {}, "policy_results": [], "error_text": "", "deleted": 0, "dependencies": [],
            "initiated_by": "test", "cpu": "256", "memory": "512", "reference": "test-ref",
            "tf_resources": null
        }))
        .unwrap()
    }

    fn create_test_module() -> ModuleResp {
        ModuleResp {
            module_name: "GenericModule".into(),
            module_type: "module".into(),
            version: "0.1.0-dev+54d271f068f9419a681d17702f63a45e8d6d3dbb".into(),
            ..Default::default()
        }
    }
}
