use crate::utils::test_scaffold;
use integration_tests::shared::{shared_scaffold, Fixture};

#[cfg(test)]
mod module_tests {
    use crate::utils::build_and_publish_module;

    use super::*;
    use env_common::{download_to_vec_from_modules, logic::promote_module};
    use env_defs::CloudProvider;
    use env_utils::{get_terraform_lockfile, get_terraform_tfvars, read_tf_from_zip};
    use pretty_assertions::assert_eq;
    use std::{collections::HashSet, env};

    #[tokio::test]
    async fn test_module_publish_s3bucket_invalid_provider() {
        test_scaffold(|ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");
            let publish_attempt = build_and_publish_module(
                &handler,
                &current_dir
                    .join("modules/s3bucket-dev/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.2-dev+test.10"),
            )
            .await;

            // Intentionally not publish provider first, so the module publish should fail due to missing provider

            assert!(publish_attempt.is_err());
            let modules = handler.get_all_latest_module("").await.unwrap_or_default();
            assert!(
                !modules.iter().any(|m| m.module == "s3bucket"),
                "module must not be published without its provider"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn test_module_publish_s3bucket() {
        shared_scaffold(Fixture::Providers, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_module(
                &handler,
                &current_dir
                    .join("modules/s3bucket-dev/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.2-dev+test.10"),
            )
            .await
            .unwrap();

            let modules = handler.get_all_latest_module("").await.unwrap_or_default();
            let module = modules
                .iter()
                .find(|m| m.module == "s3bucket")
                .expect("module s3bucket was not published");

            let module_vec: Vec<u8> = download_to_vec_from_modules(&handler, &module.s3_key).await;
            let lockfile_contents_result = get_terraform_lockfile(&module_vec);
            assert_eq!(lockfile_contents_result.is_ok(), true);

            let terraform_tfvars_resul = get_terraform_tfvars(&module_vec);
            assert_eq!(terraform_tfvars_resul.is_err(), true); // This is desired because the module should not include any tfvars file

            assert_eq!(module.version, "0.1.2-dev+test.10");
            assert_eq!(module.track, "dev");
            assert_eq!(module.tf_extra_environment_variables.len(), 0);
            assert_eq!(module.tf_variables.len(), 2);
            assert_eq!(
                module
                    .tf_providers
                    .iter()
                    .flat_map(|provider| provider.tf_variables.iter())
                    .count(),
                1
            );

            assert!(
                module.s3_key.starts_with("s3bucket/s3bucket-"),
                "s3_key should start with s3bucket/s3bucket"
            );
            assert!(
                module.s3_key.ends_with("-IW0.1.0.zip"),
                "s3_key should end with IW version 0.1.0"
            );
            assert_eq!(
                module.s3_key.contains(&module.version),
                false,
                "Version should not be in s3_key"
            );

            let examples = module.clone().manifest.spec.examples.unwrap();
            assert_eq!(examples[0].name, "simple-bucket");
            assert_eq!(
                examples[0].variables.get("bucketName").unwrap(),
                "mybucket-14923"
            ); // specified as bucket_name in the manifest

            assert_eq!(examples[1].name, "advanced-bucket");
            assert_eq!(
                examples[1].variables.get("bucketName").unwrap(),
                "mybucket-14923"
            ); // specified as bucket_name in the manifest
            assert_eq!(
                examples[1]
                    .variables
                    .get("tags")
                    .unwrap()
                    .get("Name")
                    .unwrap(),
                "mybucket-14923"
            );
            assert_eq!(
                examples[1]
                    .variables
                    .get("tags")
                    .unwrap()
                    .get("Environment")
                    .unwrap(),
                "dev"
            );
            assert_eq!(examples.len(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn test_module_publish_s3bucket_defaults() {
        shared_scaffold(Fixture::Providers, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_module(
                &handler,
                &current_dir
                    .join("modules/s3bucket-defaults/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.2-dev+test.10"),
            )
            .await
            .unwrap();

            let modules = handler.get_all_latest_module("").await.unwrap_or_default();
            let module = modules
                .iter()
                .find(|m| m.module == "s3bucketdefaults")
                .expect("module s3bucketdefaults was not published");

            assert_eq!(module.tf_variables.len(), 2);
            assert_eq!(
                module
                    .tf_providers
                    .iter()
                    .flat_map(|p| p.tf_variables.iter())
                    .count(),
                1
            );
            let nullable_with_default = module
                .tf_variables
                .iter()
                .find(|x| x.name == "nullable_with_default")
                .unwrap();
            assert_eq!(nullable_with_default.default, Some(serde_json::Value::Null));
            let nullable_with_default = module
                .tf_variables
                .iter()
                .find(|x| x.name == "nullable_without_default")
                .unwrap();
            assert_eq!(nullable_with_default.default, None);
        })
        .await;
    }

    #[tokio::test]
    async fn test_module_publish_3_s3bucket_versions() {
        shared_scaffold(Fixture::Providers, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            // s3bucket-simple: no other test publishes it on this backend.
            let module_dir = current_dir.join("modules/s3bucket-simple/");
            let fixture_path = module_dir.to_str().unwrap();
            for i in 0..3 {
                build_and_publish_module(
                    &handler,
                    fixture_path,
                    "dev",
                    Some(&format!("0.1.{}-dev", i)),
                )
                .await
                .unwrap();
            }

            let published_versions = || async {
                handler
                    .get_all_module_versions("s3bucketsimple", "dev")
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|m| m.version)
                    .collect::<HashSet<String>>()
            };
            let expected_versions: HashSet<String> = ["0.1.0-dev", "0.1.1-dev", "0.1.2-dev"]
                .into_iter()
                .map(String::from)
                .collect();
            assert_eq!(published_versions().await, expected_versions);

            // Ensure same version cannot be published twice
            let republish =
                build_and_publish_module(&handler, fixture_path, "dev", Some("0.1.2-dev")).await;
            assert!(republish.is_err(), "republishing 0.1.2-dev must fail");
            assert_eq!(published_versions().await, expected_versions);
        })
        .await;
    }

    #[tokio::test]
    async fn test_module_publish_s3bucket_with_backup() {
        shared_scaffold(Fixture::Providers, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_module(
                &handler,
                &current_dir
                    .join("modules/s3bucket-with-backup/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.2-dev+test.10"),
            )
            .await
            .unwrap();

            let modules = handler.get_all_latest_module("").await.unwrap_or_default();
            let module = modules
                .iter()
                .find(|m| m.module == "s3bucketwithbackup")
                .expect("module s3bucketwithbackup was not published");

            assert_eq!(module.tf_variables.len(), 2);
            assert_eq!(
                module
                    .tf_providers
                    .iter()
                    .flat_map(|p| p.tf_variables.iter().map(|v| v.name.clone()))
                    .collect::<HashSet<String>>()
                    .len(),
                1
            );
        })
        .await;
    }

    #[tokio::test]
    async fn test_module_eks_with_automapped_kubernetes() {
        shared_scaffold(Fixture::Providers, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_module(
                &handler,
                &current_dir
                    .join("modules/eks/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.2-dev+test.10"),
            )
            .await
            .unwrap();

            let modules = handler.get_all_latest_module("").await.unwrap_or_default();
            let module = modules
                .iter()
                .find(|m| m.module == "eks")
                .expect("module eks was not published");

            let zip_data = download_to_vec_from_modules(&handler, &module.s3_key).await;
            let tf_content = read_tf_from_zip(&zip_data).unwrap();
            let body = hcl::parse(&tf_content).unwrap();

            let module_eks = body.blocks().find(|b| {
                b.identifier() == "module"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("eks".to_string()))
            });
            assert_ne!(module_eks, None, "Missing webapp module");

            let locals = body.blocks().find(|b| b.identifier() == "locals");
            assert_ne!(locals, None, "Missing locals");
            let locals = locals.unwrap();
            let kubernetes_endpoint = locals
                .body()
                .attributes()
                .find(|attr| attr.key() == "kubernetes_endpoint");
            assert_ne!(
                kubernetes_endpoint, None,
                "Missing local \"kubernetes_endpoint\""
            );
            assert_eq!(
                kubernetes_endpoint.unwrap().expr.to_string(),
                "module.eks.kubernetes_endpoint",
                "kubernetes_endpoint has not been mapped correctly"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn promote_module_dev_to_alpha() {
        test_scaffold(|ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            env_common::publish_provider(
                &handler,
                &current_dir
                    .join("providers/aws-5/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                None,
                None,
                Some("0.1.2"),
            )
            .await
            .unwrap();

            build_and_publish_module(
                &handler,
                &current_dir
                    .join("modules/s3bucket-dev/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.2-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let modules = match handler.get_all_latest_module(&track).await {
                Ok(modules) => modules,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            assert_eq!(modules.len(), 1);
            assert_eq!(modules[0].module, "s3bucket");
            assert_eq!(modules[0].version, "0.1.2-dev+test.10");
            assert_eq!(modules[0].track, "dev");
            let original_s3key = modules[0].s3_key.clone();

            promote_module(
                &handler,
                &modules[0].module,
                &modules[0].version,
                &modules[0].track,
                "0.1.2-alpha+test.10",
                "alpha",
                Some("It's a good idea"),
            )
            .await
            .unwrap();

            let modules = match handler.get_all_latest_module("alpha").await {
                Ok(modules) => modules,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            assert_eq!(modules.len(), 1);
            assert_eq!(modules[0].module, "s3bucket");
            assert_eq!(modules[0].version, "0.1.2-alpha+test.10");
            assert_eq!(modules[0].track, "alpha");
            assert_eq!(modules[0].s3_key, original_s3key);
        })
        .await;
    }

    #[tokio::test]
    async fn test_module_build_with_sbom_generation() {
        shared_scaffold(Fixture::Providers, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            let manifest_path = current_dir
                .join("modules/s3bucket-dev/")
                .to_str()
                .unwrap()
                .to_string();

            // Build module with SBOM generation enabled
            let result = env_common::build_module(&handler, &manifest_path, true).await;
            assert!(
                result.is_ok(),
                "build_module with generate_sbom=true should succeed"
            );

            // Verify the SBOM file was created in the current directory
            let sbom_path = std::path::Path::new("providers-sbom.json");
            assert!(
                sbom_path.exists(),
                "providers-sbom.json should be created in CWD"
            );

            let sbom_content = std::fs::read_to_string(sbom_path)
                .expect("Should be able to read providers-sbom.json");

            // Parse as JSON and validate CycloneDX structure
            let sbom: serde_json::Value =
                serde_json::from_str(&sbom_content).expect("SBOM should be valid JSON");

            assert_eq!(sbom["bomFormat"], "CycloneDX", "Should be CycloneDX format");
            assert!(
                sbom["specVersion"].as_str().unwrap().starts_with("1."),
                "Should have a valid CycloneDX spec version"
            );
            assert!(
                sbom["components"].as_array().unwrap().len() > 0,
                "SBOM should contain at least one component"
            );

            // Verify that the AWS provider is listed (from lockfile cataloger or binary scan)
            let components = sbom["components"].as_array().unwrap();
            let has_aws_provider = components.iter().any(|c| {
                let name = c["name"].as_str().unwrap_or("");
                name.contains("aws")
            });
            assert!(has_aws_provider, "SBOM should contain the AWS provider");

            // Clean up
            let _ = std::fs::remove_file(sbom_path);
        })
        .await;
    }
}
