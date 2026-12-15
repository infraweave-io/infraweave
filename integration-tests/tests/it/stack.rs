use crate::utils::{test_scaffold, EnvGuard};
use integration_tests::shared::{shared_scaffold, Fixture};

#[cfg(test)]
mod stack_tests {
    use crate::utils::build_and_publish_module;

    use super::*;
    use env_common::{
        download_to_vec_from_modules, errors::ModuleError, interface::GenericCloudHandler,
        promote_stack,
    };
    use env_defs::CloudProvider;
    use env_utils::read_tf_from_zip;
    use hcl::Expression;
    use pretty_assertions::assert_eq;
    use rand::Rng;
    use std::{collections::HashSet, env};

    #[tokio::test]
    async fn test_stack_publish_bucketcollection() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");
            let output_dir =
                env::temp_dir().join(format!("iw-stack-output-{}", rand::rng().next_u32()));
            assert!(
                !output_dir.exists(),
                "Output dir should not exist before build"
            );
            let output_path = output_dir.to_str().unwrap().to_string();
            {
                let _guard = EnvGuard::set("NO_VARIABLE_PROPAGATION", "true");

                build_and_publish_stack_output(
                    &handler,
                    &current_dir
                        .join("stacks/bucketcollection-dev/")
                        .to_str()
                        .unwrap()
                        .to_string(),
                    &"dev".to_string(),
                    Some("0.1.2-dev+test.10"),
                    Some(output_path),
                )
                .await
                .unwrap();
            }
            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "bucketcollection")
                .expect("stack bucketcollection was not published");
            assert_eq!(stack.version, "0.1.2-dev+test.10");
            assert_eq!(stack.track, "dev");

            let examples = stack.clone().manifest.spec.examples.unwrap();
            assert_eq!(examples[0].name, "bucketcollection");
            assert_eq!(
                examples[0]
                    .variables
                    .get("stack")
                    .unwrap()
                    .get("bucketName")
                    .unwrap(),
                "bucket1a-name",
            );

            assert_eq!(
                stack
                    .tf_providers
                    .iter()
                    .flat_map(|p| p.tf_extra_environment_variables.iter())
                    .count(),
                15
            );
            assert_eq!(stack.tf_extra_environment_variables.len(), 0);

            assert_eq!(
                stack
                    .tf_variables
                    .iter()
                    .map(|v| v.name.as_str())
                    .collect::<HashSet<&str>>(),
                HashSet::from_iter(vec!["stack__bucket_name",])
            );

            assert_eq!(
                stack
                    .tf_outputs
                    .iter()
                    .map(|o| o.name.as_str())
                    .collect::<HashSet<&str>>(),
                HashSet::from_iter(vec![
                    "bucket1a__bucket_arn",
                    "bucket1a__region",
                    "bucket1a__sse_algorithm",
                    "bucket1a__bucket_name",
                    "bucket2__bucket_arn",
                    "bucket2__region",
                    "bucket2__sse_algorithm",
                    "bucket2__bucket_name",
                ])
            );

            assert!(
                stack
                    .s3_key
                    .starts_with("bucketcollection/bucketcollection-"),
                "s3_key should start with bucketcollection/bucketcollection"
            );
            assert!(
                stack.s3_key.ends_with("-IW0.1.0.zip"),
                "s3_key should end with IW version 0.1.0"
            );
            assert_eq!(
                stack.s3_key.contains(&stack.version),
                false,
                "Version should not be in s3_key"
            );
            let original_s3key = stack.s3_key.clone();

            promote_stack(
                &handler,
                &stack.module,
                &stack.version,
                &stack.track,
                "0.1.2-alpha+test.10",
                "alpha",
                Some("It's a good idea"),
            )
            .await
            .unwrap();

            let stacks = handler
                .get_all_latest_stack("alpha")
                .await
                .unwrap_or_default();
            let promoted = stacks
                .iter()
                .find(|s| s.module == "bucketcollection")
                .expect("stack bucketcollection was not promoted to alpha");
            assert_eq!(promoted.version, "0.1.2-alpha+test.10");
            assert_eq!(promoted.track, "alpha");
            assert_eq!(promoted.s3_key, original_s3key);

            assert!(
                output_dir.join("main.tf").is_file(),
                "main.tf missing from output path"
            );
            assert!(
                output_dir.join("providers.tf").is_file(),
                "providers.tf missing from output path"
            );
            assert!(
                output_dir.join(".terraform.lock.hcl").is_file(),
                ".terraform.lock.hcl missing from output path"
            );

            let main_tf = std::fs::read_to_string(output_dir.join("main.tf"))
                .expect("Unable to read main.tf");
            let body = hcl::parse(&main_tf).unwrap();
            let has_module = body.blocks().any(|b| b.identifier() == "module");
            assert!(has_module, "main.tf should contain module blocks");

            std::fs::remove_dir_all(&output_dir).ok();
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_bucketcollection_missing_region() {
        // should add variable checks as well
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            let result = build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/bucketcollection-missing-region/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                "dev",
                Some("0.1.2-dev+test.10"),
            )
            .await;

            assert!(result.is_err());
            let stacks = handler.get_all_latest_stack("").await.unwrap_or_default();
            assert!(
                !stacks
                    .iter()
                    .any(|s| s.module == "bucketcollectionmissingregion"),
                "invalid stack must not be published"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_bucketcollection_invalid_variables() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            let result = build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/bucketcollection-invalid-variable/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                "dev",
                Some("0.1.2-dev+test.10"),
            )
            .await;

            assert!(result.is_err());
            let stacks = handler.get_all_latest_stack("").await.unwrap_or_default();
            assert!(
                !stacks
                    .iter()
                    .any(|s| s.module == "bucketcollectioninvalidvariable"),
                "invalid stack must not be published"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_route53records_with_exposed_provider_variables() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/route53records-input-all/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.4-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "route53records")
                .expect("stack route53records was not published");
            assert_eq!(stack.version, "0.1.4-dev+test.10");
            assert_eq!(stack.track, "dev");

            let examples = stack.clone().manifest.spec.examples;
            assert_eq!(examples.is_none(), true);

            assert_eq!(
                stack
                    .tf_providers
                    .iter()
                    .flat_map(|provider| provider.tf_variables.iter())
                    .count(),
                1,
                "Incorrect number of provider variables"
            );

            assert_eq!(
                stack.tf_variables.len(),
                6,
                "Incorrect number of module variables"
            );

            if let Some(route1_records) = stack
                .tf_variables
                .iter()
                .find(|v| v.name == "route1__records")
            {
                assert_eq!(route1_records._type, "list(string)");
                assert_eq!(
                    route1_records.default,
                    Some(serde_json::json!(["dev1.example.com", "dev2.example.com"]))
                );
            } else {
                assert!(false, "route1__records is missing")
            }

            if let Some(route1_ttl) = stack.tf_variables.iter().find(|v| v.name == "route1__ttl") {
                assert_eq!(route1_ttl._type, "number");
                assert_eq!(route1_ttl.default, Some(serde_json::json!(300))); // Default value in variables.tf is null, but 300 is set in claim
            } else {
                assert!(false, "route1__ttl is missing");
            }

            if let Some(route2_records) = stack
                .tf_variables
                .iter()
                .find(|v| v.name == "route2__records")
            {
                assert_eq!(route2_records._type, "list(string)");
                assert_eq!(
                    route2_records.default,
                    Some(serde_json::json!(["uat1.example.com", "uat2.example.com"]))
                );
            } else {
                assert!(false, "route1__records is missing")
            }

            if let Some(route2_ttl) = stack.tf_variables.iter().find(|v| v.name == "route2__ttl") {
                assert_eq!(route2_ttl._type, "number");
                assert_eq!(route2_ttl.default, None);
            } else {
                assert!(false, "route1__ttl is missing");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_route53records_functions_in_claim() {
        test_scaffold(|ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            env_common::publish_provider(
                &handler,
                &current_dir
                    .join("providers/aws-5-us-east-1/")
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
                    .join("modules/route53record/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.2-dev+test.10"),
            )
            .await
            .unwrap();

            build_and_publish_module(
                &handler,
                &current_dir
                    .join("modules/route53record/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.3-dev+test.10"),
            )
            .await
            .unwrap();

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/route53records-input-functions/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.4-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            assert_eq!(stacks.len(), 1);
            assert_eq!(stacks[0].module, "route53records");
            assert_eq!(stacks[0].version, "0.1.4-dev+test.10");
            assert_eq!(stacks[0].track, "dev");

            let examples = stacks[0].clone().manifest.spec.examples;
            assert_eq!(examples.is_none(), true);

            assert_eq!(
                stacks[0]
                    .tf_providers
                    .iter()
                    .flat_map(|provider| provider.tf_variables.iter())
                    .count(),
                1,
                "Incorrect number of provider variables"
            );
            println!("{:?}", stacks[0]);
            assert_eq!(
                stacks[0].tf_variables.len(),
                6,
                "Incorrect number of module variables"
            );

            if let Some(route1_records) = stacks[0]
                .tf_variables
                .iter()
                .find(|v| v.name == "stack__records")
            {
                assert_eq!(route1_records._type, "list(string)");
                assert_eq!(
                    route1_records.default,
                    Some(serde_json::json!(["uat1.example.com", "uat2.example.com"]))
                );
            } else {
                assert!(false, "route1__records is missing")
            }

            // route2__records should not exist as a variable since it uses a function expression
            assert!(
                stacks[0]
                    .tf_variables
                    .iter()
                    .find(|v| v.name == "route2__records")
                    .is_none(),
                "route2__records should not exist as it is a function expression"
            );

            if let Some(route1_ttl) = stacks[0]
                .tf_variables
                .iter()
                .find(|v| v.name == "route1__ttl")
            {
                assert_eq!(route1_ttl._type, "number");
                assert_eq!(route1_ttl.default, Some(serde_json::json!(300))); // Default value in variables.tf is null, but 300 is set in claim
            } else {
                assert!(false, "route1__ttl is missing");
            }

            if let Some(route2_ttl) = stacks[0]
                .tf_variables
                .iter()
                .find(|v| v.name == "route2__ttl")
            {
                assert_eq!(route2_ttl._type, "number");
                assert_eq!(route2_ttl.default, None);
            } else {
                assert!(false, "route2__ttl is missing");
            }

            let stack_zip = download_to_vec_from_modules(&handler, &stacks[0].s3_key).await;
            let tf_content = read_tf_from_zip(&stack_zip).unwrap();
            let body = hcl::parse(&tf_content).unwrap();
            let module_route2 = body.blocks().find(|b| {
                b.identifier() == "module"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("route2".to_string()))
            });
            assert_ne!(module_route2, None, "Missing route2 module");

            let records_attr = module_route2
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key() == "records");
            assert_ne!(
                records_attr, None,
                "Missing records attribute in route2 module"
            );

            let records_value = records_attr.unwrap().expr().to_string();
            assert!(
                records_value.contains("concat(var.stack__records, [\"uat3.example.com\"])"),
                "Expected concat function expression in route2.records. Got:\n{}",
                records_value
            );
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_route53records_no_exposed_provider_variables() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/route53records-input-none/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.4-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "route53recordsinputnone")
                .expect("stack route53recordsinputnone was not published");
            assert_eq!(stack.version, "0.1.4-dev+test.10");
            assert_eq!(stack.track, "dev");

            let examples = stack.clone().manifest.spec.examples;
            assert_eq!(examples.is_none(), true);

            assert_eq!(
                stack
                    .tf_providers
                    .iter()
                    .flat_map(|provider| provider.tf_variables.iter())
                    .count(),
                0,
                "Incorrect number of provider variables"
            );

            assert_eq!(
                stack.tf_variables.len(),
                6,
                "Incorrect number of module variables"
            );

            if let Some(route1_records) = stack
                .tf_variables
                .iter()
                .find(|v| v.name == "route1__records")
            {
                assert_eq!(route1_records._type, "list(string)");
                assert_eq!(
                    route1_records.default,
                    Some(serde_json::json!(["dev1.example.com", "dev2.example.com"]))
                );
            } else {
                assert!(false, "route1__records is missing")
            }

            if let Some(route1_ttl) = stack.tf_variables.iter().find(|v| v.name == "route1__ttl") {
                assert_eq!(route1_ttl._type, "number");
                assert_eq!(route1_ttl.default, Some(serde_json::json!(300))); // Default value in variables.tf is null, but 300 is set in claim
            } else {
                assert!(false, "route1__ttl is missing");
            }

            if let Some(route2_records) = stack
                .tf_variables
                .iter()
                .find(|v| v.name == "route2__records")
            {
                assert_eq!(route2_records._type, "list(string)");
                assert_eq!(
                    route2_records.default,
                    Some(serde_json::json!(["uat1.example.com", "uat2.example.com"]))
                );
            } else {
                assert!(false, "route1__records is missing")
            }

            if let Some(route2_ttl) = stack.tf_variables.iter().find(|v| v.name == "route2__ttl") {
                assert_eq!(route2_ttl._type, "number");
                assert_eq!(route2_ttl.default, None);
            } else {
                assert!(false, "route1__ttl is missing");
            }
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_providermix() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/providermix/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.4-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "providermix")
                .expect("stack providermix was not published");
            assert_eq!(stack.version, "0.1.4-dev+test.10");
            assert_eq!(stack.track, "dev");

            let examples = stack.clone().manifest.spec.examples;
            assert_eq!(examples.is_none(), true);

            assert_eq!(stack.tf_variables.len(), 3);
            assert_eq!(
                stack
                    .tf_providers
                    .iter()
                    .flat_map(|p| p.tf_variables.iter())
                    .count(),
                4
            );

            assert_eq!(
                true,
                stack
                    .tf_required_providers
                    .iter()
                    .any(|rp| rp.name == "aws" && rp.source.ends_with("hashicorp/aws"))
            );
            assert_eq!(
                true,
                stack
                    .tf_required_providers
                    .iter()
                    .any(|rp| rp.name == "helm" && rp.source.ends_with("hashicorp/helm"))
            );
            assert_eq!(stack.tf_required_providers.len(), 2);

            assert_eq!(
                true,
                stack
                    .tf_lock_providers
                    .iter()
                    .any(|rp| rp.source.ends_with("hashicorp/aws"))
            );
            assert_eq!(
                true,
                stack
                    .tf_lock_providers
                    .iter()
                    .any(|rp| rp.source.ends_with("hashicorp/helm"))
            );
            assert_eq!(stack.tf_lock_providers.len(), 2);
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_static_website() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/static-website/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.4-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "staticwebsite")
                .expect("stack staticwebsite was not published");
            assert_eq!(stack.version, "0.1.4-dev+test.10");
            assert_eq!(stack.track, "dev");

            let examples = stack.clone().manifest.spec.examples;
            assert_eq!(examples.is_none(), false);

            assert_eq!(stack.tf_variables.len(), 2);
            assert_eq!(
                stack
                    .tf_providers
                    .iter()
                    .flat_map(|p| p.tf_variables.iter())
                    .map(|v| &v.name)
                    .collect::<HashSet<&String>>()
                    .len(),
                1
            );

            assert_eq!(
                true,
                stack
                    .tf_required_providers
                    .iter()
                    .any(|p| p.name == "aws" && p.source.ends_with("hashicorp/aws"))
            );
            assert_eq!(stack.tf_required_providers.len(), 1);

            assert_eq!(
                true,
                stack
                    .tf_lock_providers
                    .iter()
                    .any(|p| p.source.ends_with("hashicorp/aws"))
            );
            assert_eq!(stack.tf_lock_providers.len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_webapp_example() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/webapp-example/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.4-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "webappexample")
                .expect("stack webappexample was not published");
            assert_eq!(stack.version, "0.1.4-dev+test.10");
            assert_eq!(stack.track, "dev");

            let examples = stack.clone().manifest.spec.examples;
            assert_eq!(examples.is_none(), true);

            assert_eq!(stack.tf_variables.len(), 11);
            assert_eq!(
                stack
                    .tf_providers
                    .iter()
                    .flat_map(|p| p.tf_variables.iter())
                    .map(|v| &v.name)
                    .collect::<HashSet<&String>>()
                    .len(),
                3
            );

            assert_eq!(
                true,
                stack
                    .tf_required_providers
                    .iter()
                    .any(|p| p.name == "aws" && p.source.ends_with("hashicorp/aws"))
            );
            assert_eq!(stack.tf_required_providers.len(), 3);

            assert_eq!(
                true,
                stack
                    .tf_lock_providers
                    .iter()
                    .any(|p| p.source.ends_with("hashicorp/aws"))
            );
            assert_eq!(stack.tf_lock_providers.len(), 7);

            let zip_data = download_to_vec_from_modules(&handler, &stack.s3_key).await;
            let tf_content = read_tf_from_zip(&zip_data).unwrap();
            let body = hcl::parse(&tf_content).unwrap();
            let module_webapp = body.blocks().find(|b| {
                b.identifier() == "module"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("webapp".to_string()))
            });
            assert_ne!(module_webapp, None, "Missing webapp module");
            let depends_on = module_webapp
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key() == "depends_on");
            assert_ne!(depends_on, None, "Missing depends_on attirbute");
            if let Expression::Array(arr) = depends_on.unwrap().expr() {
                assert!(
                    arr.iter()
                        .map(|e| e.to_string())
                        .any(|e| e == "module.nginxingress"),
                    "Missing depends_on"
                );
            } else {
                assert!(false, "depens_on isn't an array")
            };
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_webapp_example_manual() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/webapp-example-manual/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.4-dev+test.10"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "webappexamplemanual")
                .expect("stack webappexamplemanual was not published");
            assert_eq!(stack.version, "0.1.4-dev+test.10");
            assert_eq!(stack.track, "dev");

            let examples = stack.clone().manifest.spec.examples;
            assert_eq!(examples.is_none(), true);

            assert_eq!(stack.tf_variables.len(), 11);
            assert_eq!(
                stack
                    .tf_providers
                    .iter()
                    .flat_map(|p| p.tf_variables.iter())
                    .map(|v| &v.name)
                    .collect::<HashSet<&String>>()
                    .len(),
                3
            );

            assert_eq!(
                true,
                stack
                    .tf_required_providers
                    .iter()
                    .any(|p| p.name == "aws" && p.source.ends_with("hashicorp/aws"))
            );
            assert_eq!(stack.tf_required_providers.len(), 3);

            //version.tf override: pin aws version
            assert_eq!(
                true,
                stack
                    .tf_lock_providers
                    .iter()
                    .any(|p| p.source.ends_with("hashicorp/aws") && p.version == "5.96.0"),
                "Version not as specified in overriden version.tf",
            );
            assert_eq!(stack.tf_lock_providers.len(), 7);

            let zip_data = download_to_vec_from_modules(&handler, &stack.s3_key).await;
            let tf_content = read_tf_from_zip(&zip_data).unwrap();
            let body = hcl::parse(&tf_content).unwrap();

            //main.tf override: depends_on
            let module_webapp = body.blocks().find(|b| {
                b.identifier() == "module"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("webapp".to_string()))
            });
            assert_ne!(module_webapp, None, "Missing webapp module");
            let depends_on = module_webapp
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key() == "depends_on");
            assert_ne!(depends_on, None, "Missing depends_on attirbute");
            if let Expression::Array(arr) = depends_on.unwrap().expr() {
                assert!(
                    arr.iter()
                        .map(|e| e.to_string())
                        .any(|e| e == "module.nginxingress"),
                    "nginxingress missing in depends_on"
                );
                assert!(
                    arr.iter().map(|e| e.to_string()).any(|e| e == "module.eks"),
                    "eks missing in depends_on"
                );
            } else {
                assert!(false, "depens_on isn't an array")
            };

            //variables.tf override
            let variable = body.blocks().find(|b| {
                b.identifier() == "variable"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("kubernetes_token".to_string()))
            });
            assert_ne!(variable, None, "Missing \"kubernetes_token\" variable");
            let default_attr = variable
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key() == "default");
            assert_ne!(
                default_attr, None,
                "Missing default attribute on variable \"kubernetes_token\""
            );
            assert_eq!(
                default_attr.unwrap().expr(),
                &hcl::Expression::String("ABC123".to_string()),
                "Variable \"kubernetes_token\" has incorrect default value"
            );

            //provider.tf override
            let provider = body.blocks().find(|b| {
                b.identifier() == "provider"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("aws".to_string()))
            });
            assert_ne!(provider, None, "Missing \"aws\" provider block");
            let fips_attr = provider
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key() == "use_fips_endpoint");
            assert_ne!(
                fips_attr, None,
                "\"use_fips_endpoint\" attribute missing on \"aws\" provider"
            );
            assert_eq!(
                fips_attr.unwrap().expr(),
                &hcl::Expression::Bool(true),
                "\"use_fips_endpoint\" is not true"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_multiline_policy_with_reference() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            // Publish provider
            // Publish S3Bucket module for s3bucket
            // Publish IAMRole module for iamrole
            // Publish the stack
            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/bucket-with-policy-reference/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.0-dev+test.1"),
            )
            .await
            .unwrap();

            let track = "".to_string();
            let stacks = handler.get_all_latest_stack(&track).await.unwrap();

            let stack = stacks
                .iter()
                .find(|s| s.module == "bucketwithiampolicy")
                .expect("stack bucketwithiampolicy was not published");

            // Download and parse the generated Terraform
            let zip_data = download_to_vec_from_modules(&handler, &stack.s3_key).await;
            let tf_content = read_tf_from_zip(&zip_data).unwrap();

            println!("Generated Terraform:\n{}", tf_content);

            let body = hcl::parse(&tf_content).unwrap();

            // Find the iamrole module
            let module_iamrole = body.blocks().find(|b| {
                b.identifier() == "module"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("iamrole".to_string()))
            });
            assert_ne!(module_iamrole, None, "Missing iamrole module");

            // Find the inline_policy attribute
            let inline_policy_attr = module_iamrole
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key() == "inline_policy");
            assert_ne!(inline_policy_attr, None, "Missing inline_policy attribute");

            // Verify the policy is a heredoc (not a quoted string with escaped newlines)
            match inline_policy_attr.unwrap().expr() {
                Expression::TemplateExpr(template) => {
                    match template.as_ref() {
                        hcl::expr::TemplateExpr::Heredoc(heredoc) => {
                            // Verify the references to both buckets were substituted
                            assert!(
                                heredoc.template.contains("${module.s3bucket.bucket_arn}"),
                                "Policy should contain reference to s3bucket's ARN, got: {}",
                                heredoc.template
                            );
                            assert!(
                                heredoc.template.contains("${module.s3bucket2.bucket_arn}"),
                                "Policy should contain reference to s3bucket2's ARN, got: {}",
                                heredoc.template
                            );
                            // Verify JSON structure is preserved
                            assert!(
                                heredoc.template.contains("s3:ListBucket"),
                                "Policy should contain s3:ListBucket action"
                            );
                            assert!(
                                heredoc.template.contains("s3:GetObject"),
                                "Policy should contain s3:GetObject action"
                            );
                            // Verify it's actual JSON with newlines, not escaped
                            assert!(
                                heredoc.template.contains("\n"),
                                "Policy should contain actual newlines, not escaped ones"
                            );
                        }
                        hcl::expr::TemplateExpr::QuotedString(_) => {
                            panic!(
                                "Policy should use Heredoc for multiline content, not QuotedString"
                            );
                        }
                    }
                }
                _ => {
                    panic!("Policy should be a TemplateExpr");
                }
            }
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_with_stack_variables() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/bucketcollection-stack-vars/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.0-dev+test.1"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "bucketcollectionstackvars")
                .expect("Stack not found");

            assert_eq!(stack.version, "0.1.0-dev+test.1");
            assert_eq!(stack.track, "dev");

            // Check that stack-level variable was created
            let stack_vars: Vec<&str> = stack
                .tf_variables
                .iter()
                .filter(|v| v.name.starts_with("stack__"))
                .map(|v| v.name.as_str())
                .collect();

            assert!(
                stack_vars.contains(&"stack__environment"),
                "Stack variable 'stack__environment' not found. Found variables: {:?}",
                stack.tf_variables.iter().map(|v| &v.name).collect::<Vec<_>>()
            );

            // Check that bucket variables don't exist because they were replaced
            // with references to the stack variable in the dependency map
            let has_bucket1a_var = stack
                .tf_variables
                .iter()
                .any(|v| v.name == "bucket1a__bucket_name");

            let has_bucket2_var = stack
                .tf_variables
                .iter()
                .any(|v| v.name == "bucket2__bucket_name");

            // These should be false because the variables are resolved via dependency map
            assert!(
                !has_bucket1a_var,
                "bucket1a__bucket_name should not be a top-level variable (resolved via dependency map)"
            );
            assert!(
                !has_bucket2_var,
                "bucket2__bucket_name should not be a top-level variable (resolved via dependency map)"
            );

            // Verify example structure includes stack variables
            let examples = stack.clone().manifest.spec.examples.unwrap();
            assert_eq!(examples[0].name, "bucketcollection-stack-vars-example");

            let stack_vars_in_example = examples[0].variables.get("stack");
            assert!(
                stack_vars_in_example.is_some(),
                "Example doesn't have 'stack' section in variables"
            );

            let environment_val = stack_vars_in_example
                .unwrap()
                .get("environment");
            assert!(
                environment_val.is_some(),
                "Example doesn't have 'environment' in stack variables"
            );
            assert_eq!(
                environment_val.unwrap().as_str().unwrap(),
                "production"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn test_stack_publish_with_lifecycle() {
        shared_scaffold(Fixture::ProvidersAndModules, |ctx| async move {
            let handler = ctx.api_handler.clone();
            let current_dir = env::current_dir().expect("Failed to get current directory");

            build_and_publish_stack(
                &handler,
                &current_dir
                    .join("stacks/bucketcollection-lifecycle/")
                    .to_str()
                    .unwrap()
                    .to_string(),
                &"dev".to_string(),
                Some("0.1.0-dev+test.1"),
            )
            .await
            .unwrap();

            let track = "".to_string();

            let stacks = match handler.get_all_latest_stack(&track).await {
                Ok(stacks) => stacks,
                Err(_e) => {
                    let empty: Vec<env_defs::ModuleResp> = vec![];
                    empty
                }
            };

            let stack = stacks
                .iter()
                .find(|s| s.module == "bucketcollectionlifecycle")
                .expect("Stack not found");

            assert_eq!(stack.version, "0.1.0-dev+test.1");
            assert_eq!(stack.track, "dev");

            // Check that stack-level variable was created
            let stack_vars: Vec<&str> = stack
                .tf_variables
                .iter()
                .filter(|v| v.name.starts_with("stack__"))
                .map(|v| v.name.as_str())
                .collect();

            assert!(
                stack_vars.contains(&"stack__enable_two_buckets"),
                "Stack variable 'stack__enable_two_buckets' not found. Found variables: {:?}",
                stack
                    .tf_variables
                    .iter()
                    .map(|v| &v.name)
                    .collect::<Vec<_>>()
            );

            // Verify example structure includes stack variables
            let examples = stack.clone().manifest.spec.examples.unwrap();
            assert_eq!(examples[0].name, "bucketcollection-lifecycle-example");

            let stack_vars_in_example = examples[0].variables.get("stack");
            assert!(
                stack_vars_in_example.is_some(),
                "Example doesn't have 'stack' section in variables"
            );

            // Download and parse the generated Terraform
            let zip_data = download_to_vec_from_modules(&handler, &stack.s3_key).await;
            let tf_content = read_tf_from_zip(&zip_data).unwrap();

            println!("Generated Terraform:\n{}", tf_content);

            let body = hcl::parse(&tf_content).unwrap();

            let module_bucket2 = body.blocks().find(|b| {
                b.identifier() == "module"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("bucket2".to_string()))
            });
            assert_ne!(module_bucket2, None, "Missing bucket2 module");

            let lifecycle = module_bucket2
                .unwrap()
                .body()
                .blocks()
                .find(|attr| attr.identifier() == "lifecycle");
            assert_ne!(lifecycle, None, "Missing lifecycle block");
            let enabled = lifecycle
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key.as_str() == "enabled");
            assert_ne!(
                enabled, None,
                "Missing expected enabled attribute in lifecycle"
            );
            assert_eq!(
                enabled.unwrap().expr.to_string(),
                "var.stack__enable_two_buckets"
            );

            let bucket2_arn_output = body.blocks().find(|b| {
                b.identifier() == "output"
                    && b.labels()
                        .contains(&hcl::BlockLabel::String("bucket2__bucket_arn".to_string()))
            });
            assert_ne!(bucket2_arn_output, None, "Missing bucket2 output");
            let bucket2_arn_output_value = bucket2_arn_output
                .unwrap()
                .body()
                .attributes()
                .find(|attr| attr.key() == "value");
            assert_ne!(
                bucket2_arn_output_value, None,
                "Value of bucket2 output arn missing"
            );
            // Verify try is used, tenary that checks module existens first, will taint all outputs as sensitive
            assert_eq!(
                bucket2_arn_output_value.unwrap().expr.to_string(),
                "try(module.bucket2.bucket_arn, null)"
            )
        })
        .await;
    }

    async fn build_and_publish_stack(
        handler: &GenericCloudHandler,
        manifest_path: &str,
        track: &str,
        version_arg: Option<&str>,
    ) -> anyhow::Result<(), ModuleError> {
        build_and_publish_stack_output(handler, manifest_path, track, version_arg, None).await
    }

    async fn build_and_publish_stack_output(
        handler: &GenericCloudHandler,
        manifest_path: &str,
        track: &str,
        version_arg: Option<&str>,
        output_path: Option<String>,
    ) -> anyhow::Result<(), ModuleError> {
        match env_common::build_stack(handler, manifest_path, false, output_path).await {
            Ok((stack_module, stack_zip)) => {
                env_common::publish_stack(handler, version_arg, track, stack_module, stack_zip)
                    .await
            }
            Err(e) => Err(e),
        }
    }
}
