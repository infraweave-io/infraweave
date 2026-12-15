use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD as base64;
use base64::Engine;
use env_defs::{
    get_module_identifier, Casings, CloudProvider, DeploymentManifest, Lifecycle, ModuleExample,
    ModuleManifest, ModuleResp, ModuleVersionDiff, Provider, ProviderResp, StackManifest,
    TfLockProvider, TfOutput, TfRequiredProvider, TfVariable,
};
use env_utils::{
    clean_root, flatten_and_convert_first_level_keys_to_snake_case, get_providers_from_lockfile,
    get_timestamp, get_version_track, indent, merge_json_dicts, read_stack_directory,
    read_tf_directory, read_tf_from_zip, run_terraform_provider_lock, semver_parse,
    semver_parse_without_build, tempdir, to_camel_case, to_snake_case, zero_pad_semver,
};
use futures::stream::{self, StreamExt};
use hcl::{Expression, Identifier, Value as HclValue};
use log::{debug, info};
use regex::Regex;
use serde_json::Value as JsonValue;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fmt::Write,
    path::Path,
};
use uuid::Uuid;

pub struct ModuleStackData {
    terraform_module_code: String,
    terraform_variable_code: String,
    terraform_output_code: String,
    #[allow(unused)]
    providers: Vec<TfRequiredProvider>, // Deprecated
    #[allow(unused)]
    tf_extra_environment_variables: Vec<String>,
    #[allow(unused)]
    tf_providers: Vec<ProviderResp>,
}

use crate::{
    errors::ModuleError,
    interface::GenericCloudHandler,
    logic::{
        api_infra::{get_default_cpu, get_default_memory},
        api_module::{
            compare_latest_version, download_to_vec_from_modules, insert_module, upload_module,
        },
        api_provider::upload_provider_cache,
        tf_input_resolver::TfInputResolver,
        tf_provider_mgmt::TfProviderMgmt,
        tf_root_module::{module_block, providers, variables},
        utils::{ensure_track_matches_version, ModuleType},
    },
};

pub async fn build_stack(
    handler: &GenericCloudHandler,
    manifest_path: &str,
    generate_sbom: bool,
    output_path: Option<String>,
) -> anyhow::Result<(ModuleResp, Vec<u8>), ModuleError> {
    println!("Building stack from {}", manifest_path);

    let mut stack_manifest = get_stack_manifest(manifest_path);

    validate_stack_name(&stack_manifest)?;
    validate_stack_kind(&stack_manifest)?;

    let claims = get_claims_in_stack(manifest_path)?;
    let claim_modules = get_modules_in_stack(handler, &claims).await;

    let propagate_variable = match std::env::var("NO_VARIABLE_PROPAGATION") {
        Ok(val) => !(val.to_lowercase() == "true" || val == "1"),
        Err(_) => true,
    };
    let should_propagate_variable = |s: &String| propagate_variable || s.starts_with("stack__");

    validate_claim_modules(&claim_modules)?;

    let output_dir = match output_path {
        Some(val) => Path::new(&val).to_owned(),
        None => tempdir().unwrap().path().to_owned(),
    };

    // Download and merge providers
    let requested_providers: HashSet<&String> = claim_modules
        .iter()
        .flat_map(|e| &e.1.manifest.spec.providers)
        .map(|e| &e.name)
        .collect();

    let mut stack_providers: Vec<ProviderResp> = Vec::new();
    for requested_provider in requested_providers {
        info!("Querying version for provider {requested_provider}");
        match handler
            .get_latest_provider_version(requested_provider)
            .await
        {
            Ok(response) => match response {
                Some(provider_resp) => stack_providers.push(provider_resp),
                None => panic!("No version exists for provider {requested_provider}"),
            },
            Err(_) => panic!("Failde to query catalog for provider {requested_provider}"),
        }
    }

    let variable_collection = collect_module_variables_with_stack(
        &claim_modules,
        stack_manifest.spec.stack_variable_definitions.as_ref(),
    );
    let output_collection = collect_module_outputs(&claim_modules);

    let tf_input_resolver = TfInputResolver::new(
        variable_collection.keys().cloned().collect(),
        output_collection.keys().cloned().collect(),
    );

    let mut tf_provider_mgmt = TfProviderMgmt::new();
    let mut tf_root_modules: Vec<hcl::Block> = Vec::new();

    let manual_tf = read_tf_directory(Path::new(manifest_path)).unwrap();

    if !manual_tf.is_empty() {
        info!("Found terraform code, importing");
        hcl::parse(&manual_tf)
            .unwrap_or_else(|e| {
                panic!(
                    "Unable to read terraform code from stack folder {}: {:?}",
                    manifest_path, e
                )
            })
            .blocks()
            .for_each(|block| {
                if block.identifier() == "module" {
                    tf_root_modules.push(update_source(block, &claim_modules));
                } else {
                    tf_provider_mgmt.add_block(block);
                }
            })
    }

    for provider in stack_providers.clone().iter_mut() {
        let zip_data = if http_client::is_http_mode_enabled() {
            http_client::http_download_provider(&provider.s3_key)
                .await
                .unwrap_or_else(|e| {
                    panic!(
                        "Failed to download provider {} via HTTP: {:?}",
                        provider.name, e
                    )
                })
        } else {
            let url = handler
                .generate_presigned_url(&provider.s3_key, "modules")
                .await?;
            env_utils::download_zip_to_vec(&url).await?
        };
        let tf_content = read_tf_from_zip(&zip_data).unwrap();
        hcl::parse(&tf_content)
            .unwrap_or_else(|e| {
                panic!(
                    "Unable to read terraform code from provider {}@{}: {:?}",
                    provider.name, provider.version, e
                )
            })
            .blocks()
            .for_each(|block| {
                if block.identifier() == "variable" {
                    let variable_name = block
                        .labels()
                        .first()
                        .cloned()
                        .unwrap()
                        .as_str()
                        .to_string();
                    if let Some(mapping) = stack_manifest.spec.locals.as_ref() {
                        if !mapping
                            .contains_key(serde_yaml::Value::String(to_camel_case(&variable_name)))
                        {
                            tf_provider_mgmt.add_block(block);
                        } else {
                            info!(
                                "Variable {} is skipped, definied as locals in stack",
                                to_camel_case(&variable_name)
                            );
                        }
                    } else {
                        tf_provider_mgmt.add_block(block);
                    }
                } else if block.identifier() == "locals" {
                    let mut new_block = block.clone();
                    if let Some(mapping) = stack_manifest.spec.locals.as_ref() {
                        for attribute in new_block.body.attributes_mut() {
                            if let Some(val) = mapping
                                .get(serde_yaml::Value::String(to_camel_case(attribute.key())))
                            {
                                attribute.expr = tf_input_resolver.resolve(val.clone()).unwrap();
                                info!(
                                    "Updated locals: {}",
                                    hcl::format::to_string(&attribute.clone()).unwrap().trim()
                                );
                            }
                        }
                    }
                    tf_provider_mgmt.add_block(&new_block);
                } else {
                    tf_provider_mgmt.add_block(block)
                }
            });
    }

    if let Some(mapping) = stack_manifest.spec.locals.as_ref() {
        let to_remove = mapping
            .iter()
            .map(|(k, _)| to_snake_case(k.as_str().unwrap()))
            .collect::<Vec<String>>();
        stack_providers.iter_mut().for_each(|provider| {
            provider
                .tf_variables
                .retain(|v| !to_remove.contains(&v.name));
        });
    }

    // Collect modules
    for module in claim_modules
        .iter()
        .map(|(_, module)| (&module.s3_key, module))
        .collect::<HashMap<_, _>>()
        .into_values()
    {
        let zip_data = if http_client::is_http_mode_enabled() {
            http_client::http_download_module_zip(&module.track, &module.module, &module.version)
                .await
                .map_err(|e| {
                    anyhow!(
                        "Failed to download module {} ({}) via HTTP: {}",
                        module.module,
                        module.version,
                        e
                    )
                })?
        } else {
            let url = handler
                .generate_presigned_url(&module.s3_key, "modules")
                .await?;
            env_utils::download_zip_to_vec(&url).await?
        };
        env_utils::unzip_vec_to(&zip_data, &output_dir)?;
        // Clean modules(remove provider) "iw-generated-providers.tf"
        clean_root(&output_dir).unwrap_or_else(|e| {
            panic!(
                "Unable to clean root files from {}: {:?}",
                output_dir.display(),
                e
            )
        });
    }

    // Create list of all dependencies between modules
    // Maps every "{{ ModuleName::DeploymentName::OutputName }}" to the output key such as "module.DeploymentName.OutputName"
    let dependency_map = generate_dependency_map(&variable_collection, &output_collection)?;

    for (variable_name, tf_variable) in variable_collection.clone() {
        if dependency_map.contains_key(&variable_name) || !should_propagate_variable(&variable_name)
        {
            continue;
        }
        let mut var = tf_variable.clone();
        var.name = variable_name.clone();
        tf_provider_mgmt.add_block(&var.to_block());
    }

    let lifecycles_enabled = stack_manifest
        .spec
        .lifecycles
        .clone()
        .and_then(|l| l.enabled)
        .unwrap_or(HashMap::new());

    for (output_name, tf_output) in output_collection.clone() {
        let value: Vec<&str> = output_name.split("__").collect();
        let module_name = value[0];
        tf_provider_mgmt.add_block(
            &TfOutput {
                name: output_name.clone(),
                value: match lifecycles_enabled.contains_key(module_name) {
                    true => format!("try(module.{}, null)", value.join(".")),
                    false => format!("module.{}", value.join(".")),
                },
                ..tf_output
            }
            .to_block(),
        );
    }

    let claim_dependencies = stack_manifest.spec.dependencies.clone().unwrap_or_default();

    // Generate module calls (main.tf).

    for (deployment, module) in claim_modules.iter().cloned() {
        if tf_root_modules
            .iter()
            .flat_map(|b| b.labels().iter().map(|bl| bl.as_str()))
            .any(|name| name == deployment.metadata.name.clone())
        {
            println!(
                "Skipping module {}, since it has already been imported from {}",
                deployment.metadata.name.clone(),
                manifest_path
            );
            continue;
        }
        let lifecycle_enabled_variable = match lifecycles_enabled.get(&deployment.metadata.name) {
            Some(v) => Some(Lifecycle {
                enabled: tf_input_resolver
                    .resolve(serde_yaml::Value::String(v.clone()))
                    .unwrap()
                    .to_string(),
            }),
            None => None,
        };
        tf_root_modules.push(module_block(
            &deployment,
            &variables(
                &module
                    .tf_variables
                    .iter()
                    .map(|tf_var| {
                        (
                            tf_var.name.clone(),
                            {
                                let fq_name = format!(
                                    "{}__{}",
                                    deployment.metadata.name.clone(),
                                    tf_var.name.clone()
                                );
                                if should_propagate_variable(&fq_name) {
                                    Some(fq_name)
                                } else {
                                    None
                                }
                            },
                            tf_var.required(),
                        )
                    })
                    .collect(),
                &deployment,
                &tf_input_resolver,
            )?,
            &providers(&module.tf_providers),
            &claim_dependencies
                .iter()
                .filter(|d| d.for_claim == deployment.metadata.name)
                .flat_map(|d| d.depends_on.clone().into_iter())
                .collect(),
            lifecycle_enabled_variable,
            &format!("./{}", module.module_path()),
        ));
    }

    let tf_stack_providers = hcl::format::to_string(&tf_provider_mgmt.build()).unwrap();

    info!("Root provider setup:\n{}", tf_stack_providers);
    tokio::fs::write(output_dir.join("providers.tf"), &tf_stack_providers)
        .await
        .expect("Unable to write root providers.tf");

    let tf_stack_main =
        hcl::format::to_string(&hcl::Body::builder().add_blocks(tf_root_modules).build())
            .expect("Unable to build root main.tf");

    info!("Root module calls:\n{}", tf_stack_main);
    tokio::fs::write(output_dir.join("main.tf"), &tf_stack_main)
        .await
        .expect("Unable to write root main.tf");

    // Create lock-file
    let lock_result = run_terraform_provider_lock(&output_dir, generate_sbom)
        .await
        .unwrap(); // runs docker
    tokio::fs::write(
        output_dir.join(".terraform.lock.hcl"),
        &lock_result.lockfile,
    )
    .await
    .expect("Unable to write lock-file to stack");

    if let Some(sbom) = &lock_result.sbom {
        tokio::fs::write("providers-sbom.json", sbom)
            .await
            .expect("Unable to write SBOM file");
        println!("Generated providers SBOM: providers-sbom.json");
    }

    let _tf_variables: Vec<TfVariable> = variable_collection
        .iter()
        .filter(|(key, _)| !dependency_map.contains_key(*key))
        .map(|(key, value)| {
            let mut v = value.clone();
            v.name = key.to_string();
            v
        })
        .collect();
    let tf_variables = _tf_variables
        .iter()
        .filter(|x| !x.name.starts_with("INFRAWEAVE_"))
        .filter(|x| should_propagate_variable(&x.name))
        .cloned()
        .collect::<Vec<TfVariable>>();
    let tf_extra_environment_variables = _tf_variables
        .iter()
        .filter(|x| x.name.starts_with("INFRAWEAVE_"))
        .map(|v| v.name.clone())
        .collect::<Vec<String>>();
    let tf_outputs = tf_provider_mgmt
        .output()
        .iter()
        .map(TfOutput::from_block)
        .collect::<Result<Vec<_>, _>>()?;
    let tf_required_providers = tf_provider_mgmt
        .terraform()
        .clone()
        .iter()
        .flat_map(|b| b.body().blocks())
        .filter(|b| b.identifier() == "required_providers")
        .flat_map(|b| b.body().attributes())
        .map(|a| {
            if let Expression::Object(map) = a.expr() {
                let source = match map
                    .get(&hcl::ObjectKey::Identifier(
                        Identifier::new("source").unwrap(),
                    ))
                    .unwrap()
                {
                    Expression::String(val) => val.to_string(),
                    _ => panic!("Missing source for required_provider \"{}\"", a.key()),
                };
                let version = match map
                    .get(&hcl::ObjectKey::Identifier(
                        Identifier::new("version").unwrap(),
                    ))
                    .unwrap()
                {
                    Expression::String(val) => val.to_string(),
                    _ => panic!("Missing version for required_provider \"{}\"", a.key()),
                };
                return TfRequiredProvider {
                    name: a.key().to_string(),
                    version,
                    source,
                };
            }
            panic!("required_provider {} has and incorrect body", a.key())
        })
        .collect::<Vec<TfRequiredProvider>>();
    let tf_lock_providers = get_providers_from_lockfile(&lock_result.lockfile).unwrap();
    let providers: Vec<Provider> = stack_providers
        .iter()
        .map(|tf_provider| Provider {
            name: tf_provider.name.clone(),
        })
        .collect();

    let stack_manifest_clone = stack_manifest.clone();

    let tf_stack_provider_variables = stack_providers
        .iter()
        .flat_map(|provider| provider.tf_variables.clone())
        .collect::<Vec<TfVariable>>();

    validate_examples(
        &tf_stack_provider_variables,
        &tf_variables,
        &mut stack_manifest.spec.examples,
    )?;

    let module_manifest = ModuleManifest {
        metadata: env_defs::Metadata {
            name: stack_manifest.metadata.name.clone(),
        },
        kind: stack_manifest.kind.clone(),
        spec: env_defs::ModuleSpec {
            module_name: stack_manifest.spec.stack_name.clone(),
            version: stack_manifest.spec.version.clone(),
            description: stack_manifest.spec.description.clone(),
            reference: stack_manifest.spec.reference.clone(),
            examples: stack_manifest.spec.examples.clone(),
            cpu: Some(
                stack_manifest_clone
                    .spec
                    .cpu
                    .unwrap_or_else(get_default_cpu),
            ),
            memory: Some(
                stack_manifest_clone
                    .spec
                    .memory
                    .unwrap_or_else(get_default_memory),
            ),
            providers,
        },
        api_version: stack_manifest.api_version.clone(),
    };

    let stack_data = Some(env_defs::ModuleStackData {
        modules: claim_modules
            .iter()
            .map(|(_d, m)| env_defs::StackModule {
                module: m.module.clone(),
                version: m.version.clone(),
                track: m.track.clone(),
                s3_key: m.s3_key.clone(),
            })
            .collect(),
    });

    let stack_manifest_clone = stack_manifest.clone();
    let cpu = stack_manifest_clone
        .spec
        .cpu
        .as_ref()
        .unwrap_or(&get_default_cpu())
        .to_string();
    let memory = stack_manifest_clone
        .spec
        .memory
        .as_ref()
        .unwrap_or(&get_default_memory())
        .to_string();

    let identifier = Uuid::now_v7().as_simple().to_string();
    let infraweave_version =
        std::env::var("VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());

    let module = ModuleResp {
        track: "".to_string(),
        track_version: "".to_string(),
        version: "".to_string(),
        timestamp: get_timestamp(),
        module: stack_manifest.metadata.name.clone(),
        module_name: stack_manifest.spec.stack_name.clone(),
        module_type: "stack".to_string(),
        description: stack_manifest.spec.description.clone(),
        reference: stack_manifest.spec.reference.clone(),
        manifest: module_manifest,
        tf_variables,
        tf_outputs,
        tf_required_providers,
        tf_lock_providers,
        tf_extra_environment_variables: tf_extra_environment_variables,
        s3_key: format!(
            "{}/{}-{}-IW{}.zip",
            &stack_manifest.metadata.name,
            &stack_manifest.metadata.name,
            identifier,
            infraweave_version
        ),
        oci_artifact_set: None,
        stack_data,
        version_diff: None,
        cpu: cpu.clone(),
        memory: memory.clone(),
        tf_providers: stack_providers,
        deprecated: false,
        deprecated_message: None,
        ..Default::default()
    };
    let stack_zip = match env_utils::get_zip_file(
        Path::new(&output_dir),
        &Path::new(manifest_path).join("stack.yaml"),
    )
    .await
    {
        Ok(zip_file) => zip_file,
        Err(error) => {
            return Err(ModuleError::ZipError(error.to_string()));
        }
    };
    Ok((module, stack_zip))
}

fn update_source(
    block: &hcl::Block,
    module_reps: &[(DeploymentManifest, ModuleResp)],
) -> hcl::Block {
    let mut new_block = block.clone();
    let claim_name: String = block
        .labels
        .iter()
        .map(|l| l.clone().into_inner())
        .collect();
    let module_resp = module_reps
        .iter()
        .find(|(d, _)| d.metadata.name == claim_name)
        .map(|(_, m)| m);
    if let Some(modul_resp) = module_resp {
        if let Some(att) = new_block
            .body
            .attributes_mut()
            .find(|a| a.key() == "source")
        {
            att.expr = Expression::String(format!("./{}", modul_resp.module_path()));
        } else {
            panic!("source attribute it required in module, it will be updated during build, but it must exist!, problem with {}", claim_name)
        }
    }
    new_block
}

pub async fn publish_stack(
    handler: &GenericCloudHandler,
    version_arg: Option<&str>,
    track: &str,
    mut stack_module: ModuleResp,
    stack_zip: Vec<u8>,
) -> anyhow::Result<(), ModuleError> {
    println!(
        "Publishing stack {}",
        stack_module.manifest.metadata.name.clone()
    );
    if version_arg.is_some() {
        // In case a version argument is provided
        if stack_module.manifest.spec.version.is_some() {
            panic!("Version is not allowed when version is already set in module.yaml");
        }
        info!("Using version: {}", version_arg.as_ref().unwrap());
        stack_module.manifest.spec.version = Some(version_arg.unwrap().to_string());
    }

    let stack_name = stack_module.manifest.metadata.name.clone();
    let version = match stack_module.manifest.spec.version.clone() {
        Some(version) => version,
        None => {
            return Err(ModuleError::ModuleVersionMissing(
                stack_module.manifest.metadata.name.clone(),
            ));
        }
    };

    stack_module.track = track.to_string();
    stack_module.track_version = format!(
        "{}#{}",
        track,
        zero_pad_semver(version.as_str(), 3).map_err(|e| anyhow::anyhow!(e))?
    );
    stack_module.version = stack_module.manifest.spec.version.clone().unwrap();

    ensure_track_matches_version(track, &version)?;

    let _latest_version: Option<ModuleResp> =
        match compare_latest_version(handler, &stack_name, &version, track, ModuleType::Module)
            .await
        {
            Ok(existing_version) => existing_version, // Returns existing module if newer, otherwise it's the first module version to be published
            Err(error) => {
                println!("{}", error);
                std::process::exit(1); // If the module version already exists and is older, exit
            }
        };

    let _tf_content = read_tf_from_zip(&stack_zip).unwrap();

    // Version diff feature has been deprecated - always set to None for backward compatibility
    stack_module.version_diff = None;

    let zip_base64 = base64.encode(&stack_zip);

    // In HTTP mode the server validates on its side, so skip client-side validation reads.
    if !http_client::is_http_mode_enabled() {
        match compare_latest_version(
            handler,
            &stack_module.module,
            &stack_module.version,
            track,
            ModuleType::Stack,
        )
        .await
        {
            Ok(_) => (),
            Err(error) => {
                println!("{}", error);
                std::process::exit(1);
            }
        }

        if let Ok(Some(_existing_module)) = handler
            .get_latest_module_version(&stack_module.module, "")
            .await
        {
            return Err(ModuleError::ValidationError(format!(
                "A module with the name '{}' already exists. Modules and stacks cannot share the same name.",
                stack_module.module
            )));
        }
    }

    // HTTP API mode: send built stack to server for upload/storage only
    if http_client::is_http_mode_enabled() {
        info!("HTTP mode: Sending built stack to API for upload and storage");
        let module_json = serde_json::to_value(&stack_module)
            .map_err(|e| ModuleError::PublishError(format!("Failed to serialize stack: {}", e)))?;
        http_client::http_publish_stack(&zip_base64, &module_json)
            .await
            .map_err(|e| ModuleError::PublishError(format!("Failed to upload stack: {}", e)))?;
        info!("Stack uploaded successfully via HTTP API");
        return Ok(());
    }

    let all_regions = handler.get_all_regions().await?;

    let concurrency_limit_env = std::env::var("CONCURRENCY_LIMIT")
        .unwrap_or_else(|_| "".to_string())
        .parse::<usize>()
        .unwrap_or(10);

    let effective_concurrency_limit = if env_utils::runtime_env::has_local_provider_endpoints() {
        debug!("Local endpoints configured, limiting all upload operations to concurrency of 1");
        1
    } else {
        concurrency_limit_env
    };

    println!(
        "Publishing stack and ensuring providers in all regions with concurrency limit: {}",
        effective_concurrency_limit
    );

    // Combine all upload tasks into a single vector using boxed futures
    let mut all_upload_tasks: Vec<
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ModuleError>> + Send>>,
    > = Vec::new();

    //Add stack upload tasks
    for region in all_regions.iter() {
        let handler = handler.clone();
        let region = region.clone();
        let module_ref = stack_module.clone();
        let zip_base64_ref = zip_base64.clone();

        let task = Box::pin(async move {
            let region_handler = handler.copy_with_region(&region).await;
            match upload_module(&region_handler, &module_ref, &zip_base64_ref, true).await {
                Ok(_) => {
                    info!("Stack published successfully in region {}", region);
                    Ok(())
                }
                Err(error) => Err(ModuleError::UploadModuleError(error.to_string())),
            }
        });
        all_upload_tasks.push(task);
    }

    // Add provider upload tasks
    for region in all_regions.iter() {
        for provider in stack_module.tf_lock_providers.iter() {
            let handler = handler.clone();
            let region = region.clone();
            let provider = provider.clone();

            let task = Box::pin(async move {
                let region_handler = handler.copy_with_region(&region).await;
                match upload_provider_cache(&region_handler, &provider).await {
                    Ok(_) => {
                        println!(
                            "Ensured provider {} ({}) is cached in region {}",
                            provider.source, provider.version, region
                        );
                        Ok(())
                    }
                    Err(error) => Err(ModuleError::UploadModuleError(format!(
                        "Failed to upload provider {} to region {}: {}",
                        provider.source, region, error
                    ))),
                }
            });
            all_upload_tasks.push(task);
        }
    }

    let concurrency_limit = std::cmp::min(all_upload_tasks.len(), effective_concurrency_limit);
    info!(
        "Executing {} upload tasks with concurrency limit of {}",
        all_upload_tasks.len(),
        concurrency_limit
    );

    // Execute all tasks with the specified concurrency limit
    let results: Vec<Result<(), ModuleError>> = stream::iter(all_upload_tasks)
        .buffer_unordered(concurrency_limit)
        .collect()
        .await;

    // Check if any uploads failed
    for result in results {
        result?;
    }
    info!("Successfully completed all provider and stack uploads");
    Ok(())
}

fn validate_stack_name(stack_manifest: &StackManifest) -> anyhow::Result<(), ModuleError> {
    let name = stack_manifest.metadata.name.clone();
    let stack_name = stack_manifest.spec.stack_name.clone();
    let re = Regex::new(r"^[a-z][a-z0-9]+$").unwrap();
    if !re.is_match(&name) {
        return Err(ModuleError::ValidationError(format!(
            "The name {} must only use lowercase characters and numbers.",
            name,
        )));
    }
    if !stack_name.chars().next().unwrap().is_uppercase() {
        return Err(ModuleError::ValidationError(format!(
            "The stackName {} must start with an uppercase character.",
            stack_name
        )));
    }
    if !stack_name.chars().all(|c| c.is_alphanumeric()) {
        return Err(ModuleError::ValidationError(format!(
            "The stackName {} must only contain alphanumeric characters (no hyphens, underscores, or special characters).",
            stack_name
        )));
    }
    if stack_name.to_lowercase() != name {
        return Err(ModuleError::ValidationError(format!(
            "The name {} must exactly match lowercase of the stackName specified under spec {}.",
            name, stack_name
        )));
    }
    Ok(())
}

/// Server-side publish: validates version ordering and name uniqueness, then uploads to all regions.
/// Called by the internal-api when receiving a stack publish request over HTTP.
pub async fn server_publish_stack(
    handler: &GenericCloudHandler,
    module: &ModuleResp,
    zip_base64: &str,
    all_regions: &[String],
) -> Result<(), ModuleError> {
    if all_regions.is_empty() {
        return Err(ModuleError::ValidationError(
            "At least one region is required to publish stack".to_string(),
        ));
    }

    // Validate version ordering
    compare_latest_version(
        handler,
        &module.module,
        &module.version,
        &module.track,
        ModuleType::Stack,
    )
    .await
    .map_err(|e| ModuleError::ModuleVersionExists(module.version.clone(), e.to_string()))?;

    // Ensure no module exists with the same name
    if let Ok(Some(_)) = handler.get_latest_module_version(&module.module, "").await {
        return Err(ModuleError::ValidationError(format!(
            "A module with the name '{}' already exists. Modules and stacks cannot share the same name.",
            module.module
        )));
    }

    for region in all_regions.iter() {
        let region_handler = handler.copy_with_region(region).await;
        upload_module(&region_handler, module, &zip_base64.to_string(), true)
            .await
            .map_err(|e| {
                ModuleError::UploadModuleError(format!(
                    "Failed to upload stack to region {}: {}",
                    region, e
                ))
            })?;
        info!("Stack uploaded to region {}", region);
    }

    for region in all_regions.iter() {
        let region_handler = handler.copy_with_region(region).await;
        for provider in module.tf_lock_providers.iter() {
            upload_provider_cache(&region_handler, provider)
                .await
                .map_err(|e| {
                    ModuleError::UploadModuleError(format!(
                        "Failed to upload provider cache {} to region {}: {}",
                        provider.source, region, e
                    ))
                })?;
            info!(
                "Ensured provider {} ({}) is cached in region {}",
                provider.source, provider.version, region
            );
        }
    }

    info!(
        "Stack {} version {} uploaded successfully to all regions",
        module.module, module.version
    );
    Ok(())
}

pub async fn deprecate_stack(
    handler: &GenericCloudHandler,
    stack: &str,
    track: &str,
    version: &str,
    message: Option<&str>,
    all_regions: &[String],
) -> anyhow::Result<()> {
    if all_regions.is_empty() {
        return Err(anyhow!(
            "At least one region is required to deprecate stack"
        ));
    }

    info!(
        "Deprecating stack: {}, track: {}, version: {}",
        stack, track, version
    );

    // First, fetch the existing stack version to ensure it exists and get all its data
    let existing_stack = match handler.get_stack_version(stack, track, version).await? {
        Some(stack) => stack,
        None => {
            return Err(anyhow!(
                "Stack {} version {} not found in track {}",
                stack,
                version,
                track
            ));
        }
    };

    // Check if this version is already deprecated
    if existing_stack.deprecated {
        return Err(anyhow!(
            "Stack {} version {} is already deprecated",
            stack,
            version
        ));
    }

    // Check if this is the latest version - we don't allow deprecating the latest version
    let latest_stack = handler.get_latest_stack_version(stack, track).await?;

    if let Some(latest) = latest_stack {
        if latest.version == version {
            return Err(anyhow!(
                "Cannot deprecate the latest version ({}) of stack {} in track {}.\n\
                Please publish a new version that resolves the issue before deprecating this version.",
                version,
                stack,
                track
            ));
        }
    }

    // Serialize the existing stack with deprecated flag set to true and optional message
    let mut updated_stack = existing_stack.clone();
    updated_stack.deprecated = true;
    updated_stack.deprecated_message = message.map(|s| s.to_string());

    let module_table_placeholder = "modules";
    let mut transaction_items = vec![];

    let id: String = format!("MODULE#{}", get_module_identifier(stack, track));

    // Update the specific version record
    let mut stack_payload = serde_json::to_value(serde_json::json!({
        "PK": id,
        "SK": format!("VERSION#{}", zero_pad_semver(version, 3)?),
    }))
    .unwrap();

    let stack_value = serde_json::to_value(&updated_stack)?;
    merge_json_dicts(&mut stack_payload, &stack_value);

    transaction_items.push(serde_json::json!({
        "Put": {
            "TableName": module_table_placeholder,
            "Item": stack_payload
        }
    }));

    let items = serde_json::to_value(&transaction_items)?;
    let payload = env_defs::transact_write_event(&items);

    info!("Deprecating stack in all regions...");

    // Update stack in all regions
    for region in all_regions.iter() {
        let region_handler = handler.copy_with_region(region).await;

        match region_handler.run_function(&payload).await {
            Ok(_) => {
                info!(
                    "Successfully deprecated stack {} version {} in track {} in region {}",
                    stack, version, track, region
                );
            }
            Err(e) => {
                return Err(anyhow!(
                    "Failed to deprecate stack in region {}: {}",
                    region,
                    e
                ));
            }
        }
    }

    info!(
        "Successfully deprecated stack {} version {} in track {} in all regions",
        stack, version, track
    );

    Ok(())
}

fn validate_stack_kind(stack_manifest: &StackManifest) -> anyhow::Result<(), ModuleError> {
    let kind = stack_manifest.kind.clone();
    if kind != "Stack" {
        return Err(ModuleError::ValidationError(format!(
            "The kind field in stack.yaml must be 'Stack', but found '{}'.",
            kind
        )));
    }
    Ok(())
}

pub async fn get_stack_preview(
    handler: &GenericCloudHandler,
    manifest_path: &String,
) -> anyhow::Result<String, anyhow::Error> {
    println!("Preview stack from {}", manifest_path);

    let claims = get_claims_in_stack(manifest_path)?;
    let claim_modules = get_modules_in_stack(handler, &claims).await;

    let module_stack_data = generate_full_terraform_module(&claim_modules)?;

    let tf_content = format!(
        "{}\n{}\n{}",
        module_stack_data.terraform_module_code,
        module_stack_data.terraform_variable_code,
        module_stack_data.terraform_output_code
    );

    Ok(tf_content)
}

fn get_stack_manifest(manifest_path: &str) -> StackManifest {
    println!("Reading stack manifest in {}", manifest_path);
    let stack_yaml_path = Path::new(manifest_path).join("stack.yaml");
    let manifest =
        std::fs::read_to_string(&stack_yaml_path).expect("Failed to read stack manifest file");

    serde_yaml::from_str::<StackManifest>(&manifest).expect("Failed to parse stack manifest")
}

fn get_claims_in_stack(manifest_path: &str) -> Result<Vec<DeploymentManifest>, anyhow::Error> {
    println!("Reading stack claim manifests in {}", manifest_path);
    let claims = read_stack_directory(Path::new(manifest_path))?;
    Ok(claims)
}

async fn get_modules_in_stack(
    handler: &GenericCloudHandler,
    deployment_manifests: &Vec<DeploymentManifest>,
) -> Vec<(DeploymentManifest, ModuleResp)> {
    println!("Getting modules for deployment manifests");
    let mut claim_modules: Vec<(DeploymentManifest, ModuleResp)> = vec![];
    let mut module_resp_cache: HashMap<(String, String, String), ModuleResp> = HashMap::new();

    for claim in deployment_manifests {
        let module_version = match &claim.spec.module_version {
            Some(version) => version, // We expect module version to be set for all claims
            None => {
                println!("Module version is not set in claim {}", claim.metadata.name);
                std::process::exit(1); // TODO: should propagate error up instead of exiting
            }
        };
        assert_eq!(claim.spec.stack_version, None); // Stack version should not be set in claims
        let track = match get_version_track(module_version) {
            Ok(track) => track,
            Err(e) => {
                println!(
                    "Could not find track for claim {}, error: {}",
                    claim.metadata.name, e
                );
                std::process::exit(1); // TODO: should propagate error up instead of exiting
            }
        };
        let module = claim.kind.to_lowercase();
        let version = module_version.to_string();
        let cache_key = (module.clone(), track.clone(), version.clone());
        if let Some(module_resp) = module_resp_cache.get(&cache_key) {
            claim_modules.push((claim.clone(), module_resp.clone()));
        } else {
            let module_result = if http_client::is_http_mode_enabled() {
                // HTTP mode returns a bare ModuleResp; a not-found is surfaced as an error.
                match http_client::http_get_module_version(&track, &module, &version).await {
                    Ok(m) => Ok(Some(m)),
                    Err(e) if http_client::is_not_found_error(&e) => Ok(None),
                    Err(e) => Err(e),
                }
            } else {
                handler.get_module_version(&module, &track, &version).await
            };
            let module_resp = match module_result {
                Ok(result) => match result {
                    Some(m) => m,
                    None => {
                        println!(
                            "No module found with name: {} and version: {} and track {}",
                            module, version, track
                        );
                        std::process::exit(1);
                    }
                },
                Err(e) => {
                    println!("{}", e);
                    std::process::exit(1);
                }
            };
            module_resp_cache.insert(cache_key, module_resp.clone());
            claim_modules.push((claim.clone(), module_resp));
        };
    }

    claim_modules
}

pub fn generate_full_terraform_module(
    claim_modules: &Vec<(DeploymentManifest, ModuleResp)>,
) -> Result<ModuleStackData, ModuleError> {
    let variable_collection = collect_module_variables(claim_modules);
    let output_collection = collect_module_outputs(claim_modules);
    let module_collection = collect_modules(claim_modules);

    // Create list of all dependencies between modules
    // Maps every "{{ ModuleName::DeploymentName::OutputName }}" to the output key such as "module.DeploymentName.OutputName"
    let dependency_map = generate_dependency_map(&variable_collection, &output_collection)?;

    let (terraform_module_code, providers) =
        generate_terraform_modules(&module_collection, &variable_collection, &dependency_map);

    let tf_extra_environment_variables = claim_modules
        .iter()
        .flat_map(|(_d, m)| m.tf_extra_environment_variables.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();

    let terraform_variable_code = generate_terraform_variables(
        &variable_collection,
        &dependency_map,
        &tf_extra_environment_variables,
    );

    let terraform_output_code = generate_terraform_outputs(&output_collection, &dependency_map);

    let tf_providers: Vec<ProviderResp> = claim_modules
        .iter()
        .flat_map(|(_d, m)| m.tf_providers.clone())
        .collect();

    Ok(ModuleStackData {
        terraform_module_code,
        terraform_variable_code,
        terraform_output_code,
        providers,
        tf_extra_environment_variables,
        tf_providers,
    })
}
fn generate_terraform_block(
    modules: &HashMap<String, ModuleResp>,
) -> (String, Vec<TfRequiredProvider>) {
    // Pick the latest-version lock for each source
    let latest_locks = modules
        .values()
        .flat_map(|m| m.tf_lock_providers.iter().cloned())
        .fold(HashMap::new(), |mut acc, p| {
            acc.entry(p.source.clone())
                .and_modify(|existing: &mut TfLockProvider| {
                    if semver_parse(&p.version).unwrap() > semver_parse(&existing.version).unwrap()
                    {
                        *existing = p.clone();
                    }
                })
                .or_insert(p);
            acc
        });

    let name_map = modules
        .values()
        .flat_map(|m| {
            m.tf_required_providers
                .iter()
                .map(|rp| (rp.source.clone(), rp.name.clone()))
        })
        .collect::<HashMap<_, _>>();

    let providers = latest_locks
        .into_values()
        .map(|p| TfRequiredProvider {
            source: p.source.clone(),
            name: name_map
                .get(&p.source)
                .expect("missing provider name")
                .clone(),
            version: p.version.clone(),
        })
        .collect::<Vec<_>>();

    let providers_str =
        providers
            .iter()
            .fold(String::with_capacity(providers.len() * 64), |mut acc, p| {
                write!(
                    &mut acc,
                    "\n  {} = {{\n    source = \"{}\"\n    version = \"{}\"\n  }}",
                    name_map.get(&p.source).expect("missing provider name"),
                    p.source,
                    p.version,
                )
                .unwrap();
                acc
            });

    let terraform_block = format!(
        r#"
terraform {{
  required_providers {{{}
  }}
}}
"#,
        indent(&providers_str, 2)
    );

    (terraform_block, providers)
}

fn generate_terraform_modules(
    module_collection: &HashMap<String, ModuleResp>,
    variable_collection: &HashMap<String, TfVariable>,
    dependency_map: &HashMap<String, String>,
) -> (String, Vec<TfRequiredProvider>) {
    let mut terraform_modules = vec![];

    let (terraform_block_str, providers) = generate_terraform_block(module_collection);

    for (claim_name, module) in module_collection {
        let module_str = generate_terraform_module_single(
            claim_name,
            module,
            variable_collection,
            dependency_map,
        );
        terraform_modules.push(module_str);
    }

    terraform_modules.sort(); // Sort for consistent ordering
    let tf_block = format!("{}{}", terraform_block_str, terraform_modules.join("\n"));

    (tf_block, providers)
}

fn generate_terraform_module_single(
    claim_name: &str,
    module: &ModuleResp,
    variable_collection: &HashMap<String, TfVariable>,
    dependency_map: &HashMap<String, String>,
) -> String {
    let mut module_str = String::new();
    let source = module
        .s3_key
        .split('/')
        .next_back()
        .unwrap()
        .trim_end_matches(".zip");
    module_str.push_str(
        format!(
            "\nmodule \"{}\" {{\n  source = \"./{}\"\n",
            to_snake_case(claim_name),
            source,
        )
        .as_str(),
    );

    let variable_collection: std::collections::BTreeMap<_, _> =
        variable_collection.iter().collect(); // Not necessary, but for consistent ordering of variables

    for (variable_name, _variable_value) in variable_collection {
        let parts = variable_name.split("__").collect::<Vec<&str>>();
        let part_claim_name = parts[0];
        let part_var_name = parts[1];

        if part_claim_name != claim_name {
            // Skip if variable is not for this module
            continue;
        }

        if dependency_map.contains_key(variable_name) {
            let dependency_str = dependency_map.get(variable_name).unwrap();
            let variable_str = format!("\n  {} = {}", part_var_name, dependency_str);
            // if can be parses as json, then parse it and print as hcl
            if let Ok(value) = serde_json::from_str(dependency_str) {
                let hcl_value = json_to_hcl(value).to_string();
                let variable_str = format!("\n  {} = {}", part_var_name, hcl_value);
                module_str.push_str(&variable_str);
            } else {
                module_str.push_str(&variable_str);
            }
        } else {
            let variable_str = format!("\n  {} = var.{}", part_var_name, variable_name);
            module_str.push_str(&variable_str);
        }
    }
    module
        .tf_extra_environment_variables
        .iter()
        .for_each(|var| {
            let variable_str = format!("\n  {} = var.{}", var, var);
            module_str.push_str(&variable_str);
        });
    module_str.push_str("\n}");
    module_str
}

fn generate_terraform_outputs(
    output_collection: &HashMap<String, TfOutput>,
    dependency_map: &HashMap<String, String>,
) -> String {
    let mut terraform_outputs = vec![];

    for (output_name, output_value) in output_collection {
        let output_str =
            generate_terraform_output_single(output_name, output_value, dependency_map);
        terraform_outputs.push(output_str);
    }

    terraform_outputs.sort(); // Sort for consistent ordering
    terraform_outputs.join("\n")
}

fn generate_terraform_output_single(
    output_name: &str,
    _output: &TfOutput,
    _dependency_map: &HashMap<String, String>,
) -> String {
    let var_name = output_name;
    let parts = var_name.split("__").collect::<Vec<&str>>();
    let claim_name = parts[0];
    let output_name = parts[1];
    format!(
        "\noutput \"{}\" {{\n  value = module.{}.{}\n}}",
        var_name, claim_name, output_name
    )
}

fn generate_terraform_variables(
    variable_collection: &HashMap<String, TfVariable>,
    dependency_map: &HashMap<String, String>,
    tf_extra_environment_variables: &Vec<String>,
) -> String {
    let mut terraform_variables = vec![];

    for (variable_name, variable_value) in variable_collection {
        if dependency_map.contains_key(variable_name) {
            continue;
        }
        let variable_str =
            generate_terraform_variable_single(variable_name, variable_value, dependency_map);
        terraform_variables.push(variable_str);
    }

    for variable_name in tf_extra_environment_variables {
        let variable_str = format!(
            r#"
variable "{}" {{
  type = string
  description = "This is set by environment variables automatically and should not be set in the claim"
  default = ""
}}"#,
            variable_name
        );
        terraform_variables.push(variable_str);
    }

    terraform_variables.sort(); // Sort for consistent ordering
    terraform_variables.join("\n")
}

pub fn json_to_hcl(value: JsonValue) -> HclValue {
    match value {
        JsonValue::Null => HclValue::Null,
        JsonValue::Bool(b) => HclValue::Bool(b),
        JsonValue::Number(n) => {
            // Try converting to i64 first, then f64
            if let Some(i) = n.as_i64() {
                HclValue::Number(i.into())
            } else if let Some(f) = n.as_f64() {
                HclValue::Number(hcl::Number::from_f64(f).expect("failed to convert float"))
            } else {
                panic!("Unexpected number format")
            }
        }
        JsonValue::String(s) => HclValue::String(s),
        JsonValue::Array(arr) => HclValue::Array(arr.into_iter().map(json_to_hcl).collect()),
        JsonValue::Object(obj) => {
            let mut sorted_pairs: Vec<_> = obj.into_iter().collect();
            sorted_pairs.sort_by(|(a, _), (b, _)| a.cmp(b));
            let hcl_obj: indexmap::IndexMap<_, _> = sorted_pairs
                .into_iter()
                .map(|(k, v)| (k, json_to_hcl(v)))
                .collect();
            HclValue::Object(hcl_obj)
        }
    }
}

fn generate_terraform_variable_single(
    variable_name: &str,
    variable: &TfVariable,
    dependency_map: &HashMap<String, String>,
) -> String {
    let var_name = variable_name;
    let in_dependency_map = dependency_map.contains_key(var_name);

    let default_value: Option<String> = if in_dependency_map {
        Some(dependency_map.get(var_name).unwrap().to_string())
    } else {
        variable
            .default
            .as_ref()
            .map(|value| json_to_hcl(value.clone()).to_string())
    };
    let _type = variable._type.to_string();
    let _type = _type.trim_matches('"'); // remove quotes from type
    let description = variable.description.clone();
    let nullable = variable.nullable;
    let sensitive = variable.sensitive;

    let default_line = if let Some(default_value) = default_value {
        format!("\n{}", indent(&format!("default = {}", default_value), 1))
    } else {
        if !nullable {
            debug!("Default value is null and nullable is false for variable {}. This should be added as an example value", var_name);
        }
        "".to_string()
    };
    format!(
        r#"
variable "{}" {{
  type = {}{}
  description = "{}"
  nullable = {}
  sensitive = {}
}}"#,
        var_name, _type, default_line, description, nullable, sensitive
    )
}

fn generate_dependency_map(
    variable_collection: &HashMap<String, TfVariable>,
    output_collection: &HashMap<String, TfOutput>,
) -> Result<HashMap<String, String>, ModuleError> {
    let mut dependency_map = HashMap::new();

    let re = Regex::new(r"(.*?)\{\{\s*(.*?)\s*\}\}(.*)").unwrap();
    for (key, value) in variable_collection {
        if value.default.is_none() {
            continue;
        }
        let serialized_value = serde_json::to_string(&value.default).unwrap();
        // if variable anywhere matches {{ ModuleName::DeploymentName::OutputName }}, check for output references and insert into dependency_map
        for caps in re.captures_iter(serialized_value.as_str()) {
            let before_expr = &caps[1]; // Text before {{ }}
            let expr = &caps[2]; // The inner expression inside {{ }}
            let after_expr = &caps[3]; // Text after {{ }}

            let parts: Vec<&str> = expr.split("::").collect();
            if parts.len() == 3 {
                let kind = parts[0];
                let claim_name = parts[1];
                let field = parts[2];

                // field in claim: bucketName, in module input/output: bucket_name
                let field_snake_case = to_snake_case(field);

                // Handle Stack::variables::* references specially
                if kind == "Stack" && claim_name == "variables" {
                    let stack_var_key = format!("stack__{}", field_snake_case);
                    let variable_key = key.to_string();

                    if variable_collection.contains_key(&stack_var_key) {
                        let full_var_key = if before_expr == "\"" && after_expr == "\"" {
                            format!("var.{}", stack_var_key)
                        } else {
                            format!("{}${{var.{}}}{}", before_expr, stack_var_key, after_expr)
                        };
                        dependency_map.insert(variable_key, full_var_key);
                        continue;
                    } else {
                        let source_parts: Vec<&str> = key.split("__").collect();
                        let source_claim = to_camel_case(source_parts[0]);
                        let variable_name = to_camel_case(&value.name);
                        return Err(ModuleError::OutputKeyNotFound(
                            source_claim,
                            variable_name,
                            serialized_value.clone(),
                            field.to_string(),
                            claim_name.to_string(),
                        ));
                    }
                }

                let output_key = get_output_name(claim_name, &field_snake_case);
                let variable_key = key.to_string();

                if output_collection.contains_key(&output_key) {
                    let full_output_key = if before_expr == "\"" && after_expr == "\"" {
                        format!("module.{}.{}", to_snake_case(claim_name), field_snake_case)
                    } else {
                        format!(
                            "{}${{module.{}.{}}}{}",
                            before_expr,
                            to_snake_case(claim_name),
                            field_snake_case,
                            after_expr
                        )
                    };
                    dependency_map.insert(variable_key, full_output_key);
                } else if variable_collection.contains_key(&output_key) {
                    // check if variable is variables, if so use directly
                    let full_output_key = if before_expr == "\"" && after_expr == "\"" {
                        format!("var.{}", get_variable_name(claim_name, &field_snake_case))
                    } else {
                        format!(
                            "{}${{var.{}}}{}",
                            before_expr,
                            get_variable_name(claim_name, &field_snake_case),
                            after_expr
                        )
                    };
                    dependency_map.insert(variable_key, full_output_key);
                } else {
                    let source_parts: Vec<&str> = key.split("__").collect();
                    let source_claim = to_camel_case(source_parts[0]);
                    let variable_name = to_camel_case(&value.name);
                    return Err(ModuleError::OutputKeyNotFound(
                        source_claim,
                        variable_name,
                        serialized_value.clone(),
                        field.to_string(),
                        claim_name.to_string(),
                    ));
                }
            }
        }
    }

    Ok(dependency_map)
}

fn collect_modules(
    claim_modules: &Vec<(DeploymentManifest, ModuleResp)>,
) -> HashMap<String, ModuleResp> {
    let mut modules = HashMap::new();

    for (claim, module) in claim_modules {
        modules.insert(to_snake_case(&claim.metadata.name), module.clone());
    }

    modules
}

fn get_variable_name(claim_name: &str, variable_name: &str) -> String {
    format!("{}__{}", to_snake_case(claim_name), variable_name)
}

fn get_output_name(claim_name: &str, output_name: &str) -> String {
    format!("{}__{}", to_snake_case(claim_name), output_name)
}

fn collect_module_outputs(
    claim_modules: &Vec<(DeploymentManifest, ModuleResp)>,
) -> HashMap<String, TfOutput> {
    let mut outputs = HashMap::new();

    for (claim, module) in claim_modules {
        for output in &module.tf_outputs {
            let output_key = get_output_name(&claim.metadata.name, &output.name);
            outputs.insert(output_key, output.clone());
        }
    }

    outputs
}

// Create list of all variables from all modules
fn collect_module_variables(
    claim_modules: &[(DeploymentManifest, ModuleResp)],
) -> HashMap<String, TfVariable> {
    collect_module_variables_with_stack(claim_modules, None)
}

// Create list of all variables from all modules, including stack-level variables
fn collect_module_variables_with_stack(
    claim_modules: &[(DeploymentManifest, ModuleResp)],
    stack_variable_definitions: Option<&Vec<TfVariable>>,
) -> HashMap<String, TfVariable> {
    let mut variables = HashMap::new();

    for (claim, module) in claim_modules {
        let claim_variables = &claim.spec.variables;
        for tf_var in &module.tf_variables {
            let var_name = get_variable_name(&claim.metadata.name, &tf_var.name);

            // In claim: bucketName, in module: bucket_name
            let camelcase_var_name = to_camel_case(&tf_var.name);
            let new_tf_var =
                match claim_variables.get(serde_yaml::Value::String(camelcase_var_name)) {
                    Some(value) => {
                        // Variable defined in claim, use claim value
                        let mut temp_tf_var = tf_var.clone();
                        temp_tf_var.default = Some(serde_json::to_value(value).unwrap());
                        temp_tf_var
                    }
                    None => tf_var.clone(),
                };

            variables.insert(var_name, new_tf_var);
        }
    }

    // Add stack-level variables if defined
    if let Some(stack_vars) = stack_variable_definitions {
        for var_def in stack_vars {
            let var_key = format!("stack__{}", to_snake_case(&var_def.name));
            variables.insert(var_key, var_def.clone());
        }
    }

    variables
}

pub fn validate_claim_modules(
    claim_modules: &[(DeploymentManifest, ModuleResp)],
) -> Result<(), ModuleError> {
    // Ensure unique claim names
    let mut seen = std::collections::HashSet::new();
    let duplicates: Vec<String> = claim_modules
        .iter()
        .map(|(claim, _)| claim.metadata.name.clone())
        .filter(|name| !seen.insert(name.clone()))
        .collect();
    if let Some(duplicate) = duplicates.first() {
        return Err(ModuleError::DuplicateClaimNames(duplicate.clone()));
    }
    for (claim, module) in claim_modules {
        let deployment_variables: serde_yaml::Mapping = claim.spec.variables.clone();
        let provided_variables: serde_json::Value = if deployment_variables.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::to_value(&deployment_variables)
                .unwrap_or_else(|e| panic!("Error with claim '{}', {e}", claim.metadata.name))
        };
        let variables = env_utils::convert_first_level_keys_to_snake_case(&provided_variables);

        env_utils::verify_variable_claim_casing(
            &claim.metadata.name,
            &provided_variables,
            Casings::CamelCase,
        )?;

        // Provider variables (e.g. from the Terraform provider block) are only settable at
        // the Stack root, not on individual module claims inside a Stack - so they are
        // intentionally excluded here, unlike the standalone module deployment case.
        env_utils::verify_variable_existence_and_type(&module.tf_variables, &[], &variables)?;

        // Verify moduleVersion is set
        // TODO: (may support Stacks in future but need more testing)
        if claim.spec.module_version.is_none() {
            return Err(ModuleError::ModuleVersionNotSet(
                claim.metadata.name.clone(),
            ));
        }

        validate_stack_module_claim_name(claim)?;

        validate_stack_module_claim_region_is_na(claim)?;

        // Verify namespace is not set as this is ignored
        if claim.metadata.namespace.is_some() {
            return Err(ModuleError::StackModuleNamespaceIsSet(
                claim.metadata.name.clone(),
            ));
        }
    }

    validate_dependencies(claim_modules)
}

fn validate_stack_module_claim_name(claim: &DeploymentManifest) -> Result<(), ModuleError> {
    let claim_name = &claim.metadata.name;
    let re = Regex::new(r"^[a-z][a-z0-9]+$").unwrap();
    if !re.is_match(claim_name) {
        return Err(ModuleError::ValidationError(format!(
            "Claim name {} must only use lowercase characters and numbers.",
            claim_name
        )));
    }
    Ok(())
}

fn validate_stack_module_claim_region_is_na(claim: &DeploymentManifest) -> Result<(), ModuleError> {
    let region = &claim.spec.region;
    let claim_name = &claim.metadata.name;
    if region.to_uppercase() != "N/A" {
        return Err(ModuleError::ValidationError(format!(
            "Claim {} has the region \"{}\" but the value must be set to \"N/A\" when used inside stacks, since this value is overridden by the Stacks region parameter when deployed.",
            claim_name, region
        )));
    }
    Ok(())
}

fn validate_dependencies(
    claim_modules: &[(DeploymentManifest, ModuleResp)],
) -> Result<(), ModuleError> {
    let module_map = build_claim_module_map(claim_modules);

    // Ensure all references are valid
    for (claim, _) in claim_modules {
        let claim_kind = claim.kind.clone();
        let claim_name = claim.metadata.name.clone();
        let vars_json = convert_vars_to_snake_json(&claim.spec.variables);
        for (ref_kind, ref_claim, ref_field) in extract_top_level_deps(&vars_json) {
            // Skip validation for Stack::variables::* references - these are stack-level variables
            if ref_kind == "Stack" && ref_claim == "variables" {
                continue;
            }

            if claim_name == ref_claim && claim_kind == ref_kind {
                return Err(ModuleError::SelfReferencingClaim(
                    claim_kind.clone(),
                    claim_name.clone(),
                    to_camel_case(&ref_field),
                ));
            }
            if !claim_reference_exists(&module_map, &ref_kind, &ref_claim, &ref_field) {
                // TODO: Be more explicit regarding whats missing, is it claim or field.
                return Err(ModuleError::StackClaimReferenceNotFound(
                    claim.metadata.name.clone(),
                    ref_kind.clone(),
                    ref_claim.clone(),
                    to_camel_case(&ref_field),
                ));
            }
        }
    }

    // Build a dependency graph mapping each claim to the claims it depends on.
    let mut dependency_graph: HashMap<String, Vec<String>> = HashMap::new();

    // Ensure every claim appears in the graph even if it has no outgoing edges.
    for (claim, _) in claim_modules {
        dependency_graph
            .entry(claim.metadata.name.clone())
            .or_default();
    }

    // For each claim, add an edge from it to every claim referenced in its variables.
    for (claim, _) in claim_modules {
        let claim_name = claim.metadata.name.clone();
        let vars_json = convert_vars_to_snake_json(&claim.spec.variables);
        for (ref_kind, dep_claim, _ref_field) in extract_top_level_deps(&vars_json) {
            // Skip Stack::variables::* references as they're not module dependencies
            if ref_kind == "Stack" && dep_claim == "variables" {
                continue;
            }

            if module_map.contains_key(&dep_claim) {
                dependency_graph
                    .entry(claim_name.clone())
                    .or_default()
                    .push(dep_claim);
            }
        }
    }

    // Run cycle detection on the graph.
    if let Some(cycle) = detect_cycle(&dependency_graph) {
        return Err(ModuleError::CircularDependency(cycle));
    }

    Ok(())
}

/// Detects a cycle in the dependency graph.
/// Returns a vector of claim names (in order) forming the cycle if found.
fn detect_cycle(dependency_graph: &HashMap<String, Vec<String>>) -> Option<Vec<String>> {
    // Helper DFS function that returns the cycle path if found.
    fn dfs(
        node: &String,
        graph: &HashMap<String, Vec<String>>,
        visited: &mut HashSet<String>,
        stack: &mut HashSet<String>,
        path: &mut Vec<String>,
    ) -> Option<Vec<String>> {
        if !visited.contains(node) {
            visited.insert(node.clone());
            stack.insert(node.clone());
            path.push(node.clone());

            if let Some(neighbors) = graph.get(node) {
                for neighbor in neighbors {
                    if !visited.contains(neighbor) {
                        if let Some(cycle) = dfs(neighbor, graph, visited, stack, path) {
                            return Some(cycle);
                        }
                    } else if stack.contains(neighbor) {
                        // Cycle found; extract the cycle from the path.
                        if let Some(start_index) = path.iter().position(|n| n == neighbor) {
                            return Some(path[start_index..].to_vec());
                        }
                    }
                }
            }
        }
        stack.remove(node);
        path.pop();
        None
    }

    let mut visited = HashSet::new();
    let mut stack = HashSet::new();
    let mut path = Vec::new();

    for node in dependency_graph.keys() {
        if let Some(cycle) = dfs(node, dependency_graph, &mut visited, &mut stack, &mut path) {
            return Some(cycle);
        }
    }
    None
}

fn build_claim_module_map(
    claim_modules: &[(DeploymentManifest, ModuleResp)],
) -> HashMap<String, &ModuleResp> {
    claim_modules
        .iter()
        .map(|(claim, module)| (claim.metadata.name.clone(), module))
        .collect()
}

/// Turn a YAML Mapping into snake_case JSON for easy string scanning
fn convert_vars_to_snake_json(vars: &serde_yaml::Mapping) -> serde_json::Value {
    let json = if vars.is_empty() {
        serde_json::json!({})
    } else {
        serde_json::to_value(vars).unwrap()
    };
    env_utils::convert_first_level_keys_to_snake_case(&json)
}

/// Find all “{{ Kind::Claim::Field }}” references in each top‑level string
/// plus any nested string inside a top‑level map (one level deep only).
/// Returns a list of (Kind, Claim, Field) tuples.
fn extract_top_level_deps(vars: &serde_json::Value) -> Vec<(String, String, String)> {
    let re = Regex::new(r"\{\{\s*(\w+)::(\w+)::(\w+)\s*\}\}").unwrap();
    let mut deps = Vec::new();

    if let Some(obj) = vars.as_object() {
        for value in obj.values() {
            match value {
                serde_json::Value::String(s) => {
                    for cap in re.captures_iter(s) {
                        deps.push((
                            cap[1].to_string(),
                            cap[2].to_string(),
                            to_snake_case(&cap[3]),
                        ));
                    }
                }
                serde_json::Value::Array(arr) => {
                    for elem in arr {
                        if let serde_json::Value::String(s) = elem {
                            extract_from_str(s, &mut deps, &re);
                        }
                    }
                }
                serde_json::Value::Object(map) => {
                    for nested in map.values() {
                        if let serde_json::Value::String(s) = nested {
                            for cap in re.captures_iter(s) {
                                deps.push((
                                    cap[1].to_string(),
                                    cap[2].to_string(),
                                    to_snake_case(&cap[3]),
                                ));
                            }
                        }
                    }
                }
                _ => {} // Ignore non-referring types (booleans, numbers, null)
            }
        }
    }

    deps
}

fn extract_from_str(s: &str, deps: &mut Vec<(String, String, String)>, re: &Regex) {
    for cap in re.captures_iter(s) {
        deps.push((
            cap[1].to_string(),
            cap[2].to_string(),
            to_snake_case(&cap[3]),
        ));
    }
}

/// Check that the named claim exists and exports the named output or variable
fn claim_reference_exists(
    module_map: &HashMap<String, &ModuleResp>,
    kind_name: &str,
    claim_name: &str,
    field_name: &str,
) -> bool {
    module_map.get(claim_name).is_some_and(|m| {
        (m.tf_outputs.iter().any(|o| o.name == field_name)
            || m.tf_variables.iter().any(|v| v.name == field_name))
            && m.module_name == kind_name
    })
}

fn validate_examples(
    provider_variables: &[TfVariable],
    stack_variables: &[TfVariable],
    examples: &mut Option<Vec<ModuleExample>>,
) -> Result<(), ModuleError> {
    let mut errors: Vec<String> = Vec::new();
    if let Some(ref mut examples) = examples {
        for example in examples.iter() {
            errors.extend(validate_example(
                provider_variables,
                stack_variables,
                example,
            ));
        }
        if !errors.is_empty() {
            return Err(ModuleError::InvalidExampleVariable(errors.join("\n")));
        }
    }
    Ok(())
}

fn validate_example(
    provider_variables: &[TfVariable],
    stack_variables: &[TfVariable], // Contains both module and stack variables
    example: &ModuleExample,
) -> Vec<String> {
    let mut errors: Vec<String> = Vec::new();

    let provided_variables = match serde_json::to_value(&example.variables) {
        Ok(v) => v,
        Err(e) => {
            errors.push(format!("Failed to parse example variables: {}", e));
            return errors;
        }
    };

    let dont_flatten: Vec<&String> = provider_variables.iter().map(|v| &v.name).collect();
    let variables =
        flatten_and_convert_first_level_keys_to_snake_case(&provided_variables, "", dont_flatten);

    if let Err(e) = env_utils::verify_variable_existence_and_type(
        stack_variables,
        provider_variables,
        &variables,
    ) {
        errors.push(format!("\tExample \"{}\": {}", example.name, e));
    }

    // Verify that all required variables are set
    if let Err(e) = env_utils::verify_required_variables_are_set(
        stack_variables,
        provider_variables,
        &variables,
    ) {
        errors.push(format!("\tExample \"{}\": {}", example.name, e));
    }

    // Verify that all provided claim variables are in camelCase and not in snake_case
    if let Err(e) = env_utils::verify_variable_claim_casing(
        &example.name,
        &provided_variables,
        Casings::CamelCase,
    ) {
        errors.push(format!("\tExample \"{}\": {}", example.name, e));
    }

    return errors;
}

pub async fn promote_stack(
    handler: &GenericCloudHandler,
    stack: &str,
    from_version: &str,
    from_track: &str,
    to_version: &str,
    to_track: &str,
    comment: Option<&str>,
) -> anyhow::Result<()> {
    ensure_track_matches_version(to_track, to_version)?;
    match handler
        .get_stack_version(stack, from_track, &from_version)
        .await
    {
        Ok(Some(from_module_resp)) => {
            if from_module_resp.deprecated {
                return Err(anyhow!(format!(
                    "source stack {}@{} in track: {} is deprecated!",
                    stack, from_version, from_track
                )));
            }
            match handler.get_stack_version(stack, to_track, to_version).await {
                Ok(None) => {
                    let mut to_module_resp = from_module_resp.clone();
                    to_module_resp.track = to_track.to_string();
                    to_module_resp.version = to_version.to_string();
                    to_module_resp.track_version = format!(
                        "{}#{}",
                        to_track,
                        zero_pad_semver(to_version, 3)
                            .map_err(|e| anyhow::anyhow!(e))
                            .unwrap()
                    );
                    to_module_resp.comment = comment.map(str::to_string);
                    let (_diff, latest) =
                        compare_with_latest_version(handler, &to_module_resp).await?;
                    to_module_resp.version_diff = None;
                    match insert_all_regions(handler, to_module_resp, latest).await {
                        Ok(_) => {
                            return Ok(());
                        }
                        Err(e) => {
                            return Err(anyhow!("failed to upload to all regions: {}", e));
                        }
                    }
                }
                Ok(Some(_)) => {
                    return Err(anyhow!(
                        "there is already a version: {}@{} in track: {}",
                        stack,
                        to_version,
                        to_track
                    ));
                }
                Err(e) => {
                    return Err(anyhow!(
                        "unable to query for {}@{} in track: {}: {}",
                        stack,
                        to_version,
                        to_track,
                        e
                    ));
                }
            }
        }
        Ok(None) => {
            return Err(anyhow!(
                "can't find stack to promote: {}@{} in track: {}",
                stack,
                from_version,
                from_track
            ));
        }
        Err(e) => {
            return Err(anyhow!(
                "unable to query for {}@{} in track: {}: {}",
                stack,
                from_version,
                from_track,
                e
            ));
        }
    }
}

pub(super) async fn compare_with_latest_version(
    handler: &GenericCloudHandler,
    module_resp: &ModuleResp,
) -> anyhow::Result<(Option<ModuleVersionDiff>, bool)> {
    let latest = match handler
        .get_latest_stack_version(&module_resp.module, &module_resp.track)
        .await
    {
        Ok(None) => return Ok((None, true)),
        Ok(Some(module_resp)) => module_resp,
        Err(e) => {
            return Err(anyhow!(
                "unable to get latest version for {} in track {}: {}",
                &module_resp.module,
                &module_resp.track,
                e
            ))
        }
    };

    let latest_version = semver_parse(&latest.version).unwrap();
    let this_version = semver_parse(&module_resp.version).unwrap();

    if this_version.major >= latest_version.major {
        if let Ordering::Greater = this_version.cmp_precedence(&latest_version) {
            return Ok((
                compare_with(handler, &module_resp, Some(latest))
                    .await
                    .unwrap(),
                true,
            ));
        }
        return Err(anyhow!(
            "stack {}@{} already exists with an equal or higher version({}) in track {}",
            module_resp.module,
            module_resp.version,
            latest_version.to_string(),
            module_resp.track
        ));
    }
    match get_latest_version_before_next_major(handler, module_resp).await {
        Ok(Some(latest)) => {
            let latest_version = semver_parse(&latest.version).unwrap();
            if let Ordering::Greater = this_version.cmp_precedence(&latest_version) {
                return Ok((
                    compare_with(handler, &module_resp, Some(latest))
                        .await
                        .unwrap(),
                    false,
                ));
            }
            return Err(anyhow!(
                "stack {} already exists with a higher version({}, same major) in track {}",
                module_resp.module,
                latest.version,
                module_resp.track
            ));
        }
        Ok(None) => Ok((None, false)),
        Err(e) => Err(e),
    }
}

pub(super) async fn get_latest_version_before_next_major(
    handler: &GenericCloudHandler,
    module_resp: &ModuleResp,
) -> anyhow::Result<Option<ModuleResp>> {
    let version = semver_parse_without_build(&module_resp.version).unwrap();
    let upper_bound = format!(
        "{}#{}",
        module_resp.track,
        zero_pad_semver(&format!("{}.0.0", version.major + 1), 3)
            .map_err(|e| anyhow::anyhow!(e))?
    );
    match get_all_stack_versions_all(handler, &module_resp.module, &module_resp.track).await {
        Ok(modules) => {
            let mut candidates: Vec<_> = modules
                .iter()
                .filter(|m| m.track_version < upper_bound)
                .collect();
            candidates.sort_by_key(|m| m.track_version.clone());
            if candidates.is_empty() {
                return Ok(None);
            }
            return Ok(Some((*candidates.iter().next_back().unwrap()).to_owned()));
        }
        Err(e) => {
            return Err(anyhow!(
                "unable to get versions for {} in track {}: {}",
                &module_resp.module,
                &module_resp.track,
                e
            ));
        }
    }
}

pub(super) async fn get_all_stack_versions_all(
    handler: &GenericCloudHandler,
    module: &str,
    track: &str,
) -> anyhow::Result<Vec<ModuleResp>> {
    handler.get_all_stack_versions(module, track).await
}

pub(super) async fn compare_with(
    handler: &GenericCloudHandler,
    next_module_resp: &ModuleResp,
    previous_module_resp: Option<ModuleResp>,
) -> anyhow::Result<Option<ModuleVersionDiff>> {
    if let Some(previous_module_resp) = previous_module_resp {
        let previous_module_hcl_str = tf_code_for(handler, &previous_module_resp).await?;
        let next_module_hcl_str = tf_code_for(handler, next_module_resp).await?;

        // Compare with existing hcl blocks in current version
        let (additions, changes, deletions) =
            env_utils::diff_modules(&previous_module_hcl_str, &next_module_hcl_str);

        return Ok(Some(ModuleVersionDiff {
            added: additions,
            changed: changes,
            removed: deletions,
            previous_version: previous_module_resp.version.clone(),
        }));
    }
    Ok(None)
}

pub(super) async fn tf_code_for(
    handler: &GenericCloudHandler,
    module_resp: &ModuleResp,
) -> anyhow::Result<String> {
    let s3_key = &module_resp.s3_key;
    let zip = download_to_vec_from_modules(handler, s3_key).await;

    // Extract all hcl blocks from the zip file
    match env_utils::read_tf_from_zip(&zip) {
        Ok(hcl_str) => Ok(hcl_str),
        Err(error) => Err(anyhow!(
            "unable to extract terraform code from {}@{} in track {}: {}",
            module_resp.module,
            module_resp.version,
            module_resp.track,
            error
        )),
    }
}

async fn insert_all_regions(
    handler: &GenericCloudHandler,
    module_resp: ModuleResp,
    make_latest: bool,
) -> Result<(), ModuleError> {
    let all_regions = handler.get_all_regions().await?;
    let concurrency_limit_env = std::env::var("CONCURRENCY_LIMIT")
        .unwrap_or_else(|_| "".to_string())
        .parse::<usize>()
        .unwrap_or(10);

    let effective_concurrency_limit = if env_utils::runtime_env::has_local_provider_endpoints() {
        debug!("Local endpoints configured, limiting all upload operations to concurrency of 1");
        1
    } else {
        concurrency_limit_env
    };

    let mut all_upload_tasks: Vec<
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ModuleError>> + Send>>,
    > = Vec::new();

    for region in all_regions.iter() {
        let handler = handler.clone();
        let region = region.clone();
        let module_ref = module_resp.clone();

        let task = Box::pin(async move {
            let region_handler = handler.copy_with_region(&region).await;
            match insert_module(&region_handler, &module_ref, make_latest).await {
                Ok(_) => Ok(()),
                Err(e) => Err(ModuleError::UploadModuleError(format!(
                    "Unable to promote {} in region {}: {}",
                    module_ref.module, region, e
                ))),
            }
        });
        all_upload_tasks.push(task);
    }
    let concurrency_limit = std::cmp::min(all_upload_tasks.len(), effective_concurrency_limit);
    info!(
        "Executing {} upload tasks with concurrency limit of {}",
        all_upload_tasks.len(),
        concurrency_limit
    );

    // Execute all tasks with the specified concurrency limit
    let results: Vec<Result<(), ModuleError>> = stream::iter(all_upload_tasks)
        .buffer_unordered(concurrency_limit)
        .collect()
        .await;

    // Check if any uploads failed
    for result in results {
        result?;
    }

    info!("Successfully added in all regions");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use env_defs::{
        Metadata, ModuleSpec, Provider, ProviderManifest, ProviderMetaData, ProviderSpec,
        TfLockProvider, TfRequiredProvider,
    };
    use hcl::expr::TemplateExpr;
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};

    #[cfg(test)]
    mod example_validation {
        use super::*;
        use env_defs::{ModuleExample, TfVariable};
        use pretty_assertions::assert_eq;

        #[test]
        fn provider_ok() {
            let tf_provider_variables = vec![TfVariable {
                name: "tags".to_string(),
                description: "Tags to apply to resources".to_string(),
                default: None,
                sensitive: false,
                nullable: true,
                _type: serde_json::Value::String("map".to_string()),
            }];

            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    tags:
                        owner: development
                    "#,
                )
                .unwrap(),
            };
            assert_eq!(
                validate_example(&tf_provider_variables, &[], &example),
                Vec::<String>::new()
            )
        }

        #[test]
        fn provider_not_camel_case() {
            let tf_provider_variables = vec![TfVariable {
                name: "kubernetes_config".to_string(),
                description: "kubernetes_config".to_string(),
                default: None,
                sensitive: false,
                nullable: true,
                _type: serde_json::Value::String("object".to_string()),
            }];

            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    kubernetes_config:
                        owner: development
                    "#,
                )
                .unwrap(),
            };
            let errors = validate_example(&tf_provider_variables, &[], &example);
            assert_eq!(errors.len(), 1);
            assert!(errors[0] == "\tExample \"test example\": Variable name casing mismatch in claim 'test example': Provided 'kubernetes_config', expected 'kubernetesConfig'");
        }

        #[test]
        fn provider_missing_required() {
            let tf_provider_variables = vec![
                TfVariable {
                    name: "tags".to_string(),
                    description: "Tags to apply to resources".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("map".to_string()),
                },
                TfVariable {
                    name: "kubernetes_config".to_string(),
                    description: "kubernetes_config".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: true,
                    _type: serde_json::Value::String("object".to_string()),
                },
            ];

            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    kubernetesConfig:
                        owner: development
                    "#,
                )
                .unwrap(),
            };
            let errors = validate_example(&tf_provider_variables, &[], &example);
            assert!(!errors.is_empty());
            // Should report missing required variable "tags"
            assert!(errors.iter().any(|e| e.contains("tags")));
        }

        #[test]
        fn example_ok() {
            let tf_stack_variables = vec![
                TfVariable {
                    name: "bucket1a__bucket_name".to_string(),
                    description: "The name of the bucket".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("string".to_string()),
                },
                TfVariable {
                    name: "bucket1a__tags".to_string(),
                    description: "The tags to apply to the bucket".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: true,
                    _type: serde_json::Value::String("map".to_string()),
                },
                TfVariable {
                    name: "bucket2__port_mapping".to_string(),
                    description: "The port mapping".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: true,
                    _type: serde_json::Value::String("list".to_string()),
                },
            ];
            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    bucket1a:
                        bucketName: some-bucket-name
                        tags: 
                            owner: test
                    bucket2:
                        portMapping:
                            - port: 80
                              name: http
                    "#,
                )
                .unwrap(),
            };
            let errors = validate_example(&[], &tf_stack_variables, &example);
            assert_eq!(errors, Vec::<String>::new());
        }

        #[test]
        fn example_not_camel_case_valid() {
            let tf_stack_variables = vec![TfVariable {
                name: "bucket1a__bucket_name".to_string(),
                description: "The name of the bucket".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            }];
            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    bucket1a:
                        bucket_name: some-bucket-name
                    "#,
                )
                .unwrap(),
            };
            let errors = validate_example(&[], &tf_stack_variables, &example);
            assert!(errors.is_empty());
        }

        #[test]
        fn module_missing_required() {
            let tf_stack_variables = vec![
                TfVariable {
                    name: "bucket1a__bucket_name".to_string(),
                    description: "The name of the bucket".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("string".to_string()),
                },
                TfVariable {
                    name: "bucket1a__tags".to_string(),
                    description: "The tags to apply to the bucket".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: true,
                    _type: serde_json::Value::String("map".to_string()),
                },
            ];
            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    bucket1a:
                        tags:
                            env: dev
                            department: engineering
                    "#,
                )
                .unwrap(),
            };
            let errors = validate_example(&[], &tf_stack_variables, &example);
            assert!(!errors.is_empty());
            assert!(errors[0] == "\tExample \"test example\": Missing required variable: \"bucket1a__bucket_name\"");
        }

        #[test]
        fn multiple_issues() {
            let provider_tf_variables = vec![
                TfVariable {
                    name: "tags".to_string(),
                    description: "Tags to apply to resources".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("map".to_string()),
                },
                TfVariable {
                    name: "a_var".to_string(),
                    description: "Tags to apply to resources".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("string".to_string()),
                },
            ];
            let stack_tf_variables = vec![TfVariable {
                name: "bucket1a__bucket_name".to_string(),
                description: "The name of the bucket".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            }];
            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    claimA:
                        claimA_var1: claim variable not camelCase
                        claimACorrect: proper claim variable but not present
                    bucket1a:
                        bucket_name: correct and existing
                    a_var: provider that is not camelCase
                    bVar: provider that is camelCase
                    "#,
                )
                .unwrap(),
            };
            let errors = validate_example(&provider_tf_variables, &stack_tf_variables, &example);
            // Should have multiple errors:
            // - Variables not in camelCase
            // - Unknown variables
            // - Missing required variables (tags)
            assert!(!errors.is_empty());
            let expected_errors = ["\tExample \"test example\": Variable \"b_var\" not found. Please check the documentation for available variables; Variable \"claim_a__claim_a_correct\" not found. Please check the documentation for available variables; Variable \"claim_a__claim_a_var1\" not found. Please check the documentation for available variables", "\tExample \"test example\": Missing required variable: \"tags\"", "\tExample \"test example\": Variable name casing mismatch in claim 'test example': Provided 'a_var', expected 'aVar'"];
            for (i, err) in errors.iter().enumerate() {
                assert_eq!(err, expected_errors[i]);
            }
        }

        #[test]
        fn all_ok() {
            let provider_tf_variables = vec![
                TfVariable {
                    name: "tags".to_string(),
                    description: "Tags to apply to resources".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("map".to_string()),
                },
                TfVariable {
                    name: "tags2".to_string(),
                    description: "Tags to apply to resources".to_string(),
                    default: Some(serde_json::Value::String("kalle".to_string())),
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("map".to_string()),
                },
            ];
            let stack_tf_variables = vec![
                TfVariable {
                    name: "bucket1a__bucket_name".to_string(),
                    description: "The name of the bucket".to_string(),
                    default: None,
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("string".to_string()),
                },
                TfVariable {
                    name: "bucket1a__force_delete".to_string(),
                    description: "force_delete default: false".to_string(),
                    default: Some(serde_json::Value::Bool(false)),
                    sensitive: false,
                    nullable: false,
                    _type: serde_json::Value::String("bool".to_string()),
                },
            ];
            let example = ModuleExample {
                name: "test example".to_string(),
                description: "".to_string(),
                variables: serde_yaml::from_str(
                    r#"
                    tags:
                        a: some value
                    bucket1a:
                        bucketName: kalle123
                    "#,
                )
                .unwrap(),
            };
            assert_eq!(
                validate_example(&provider_tf_variables, &stack_tf_variables, &example),
                Vec::<String>::new()
            )
        }
    }

    #[test]
    fn test_collect_module_variables() {
        let claim_modules = get_example_claim_modules();

        let generated_variable_collection = collect_module_variables(&claim_modules);

        let expected_variable_collection =
            {
                let mut map = BTreeMap::new();

                map.extend([
                (
                    "bucket2__bucket_name".to_string(),
                    TfVariable {
                        name: "bucket_name".to_string(),
                        default: Some(Value::String(
                            "{{ S3Bucket::bucket1a::bucketName }}-after".to_string(),
                        )),
                        _type: Value::String("string".to_string()),
                        description: "Name of the S3 bucket".to_string(),
                        nullable: false,
                        sensitive: false,
                    },
                ),
                (
                    "bucket2__input_list".to_string(),
                    TfVariable {
                        name: "input_list".to_string(),
                        default: Some("{{ S3Bucket::bucket1a::listOfStrings }}".into()),
                        _type: Value::String("list(string)".to_string()),
                        description: "Some arbitrary input list".to_string(),
                        nullable: true,
                        sensitive: false,
                    },
                ),
                (
                    "bucket2__tags".to_string(),
                    TfVariable {
                        name: "tags".to_string(),
                        default: Some(serde_json::to_value(json!(
                        {
                            "Name234": "my-s3bucket-bucket2",
                            "dependentOn": "prefix-{{ S3Bucket::bucket1a::bucketArn }}-suffix"
                        }
                        ))
                        .unwrap()),
                        _type: Value::String("map(string)".to_string()),
                        description: "Tags to apply to the S3 bucket".to_string(),
                        nullable: true,
                        sensitive: false,
                    },
                ),
                (
                    "bucket1a__bucket_name".to_string(),
                    TfVariable {
                        name: "bucket_name".to_string(),
                        default: None,
                        _type: Value::String("string".to_string()),
                        description: "Name of the S3 bucket".to_string(),
                        nullable: false,
                        sensitive: false,
                    },
                ),
                (
                    "bucket1a__input_list".to_string(),
                    TfVariable {
                        name: "input_list".to_string(),
                        default: None,
                        _type: Value::String("list(string)".to_string()),
                        description: "Some arbitrary input list".to_string(),
                        nullable: true,
                        sensitive: false,
                    },
                ),
                (
                    "bucket1a__tags".to_string(),
                    TfVariable {
                        name: "tags".to_string(),
                        default: Some(serde_json::to_value(json!(
                            {
                                "Test": "hej",
                                "AnotherTag": "something"
                            }
                        ))
                        .unwrap()),

                        _type: Value::String("map(string)".to_string()),
                        description: "Tags to apply to the S3 bucket".to_string(),
                        nullable: true,
                        sensitive: false,
                    },
                ),
            ]);
                map
            };

        // Convert generated_variable_collection to BTreeMap for consistent ordering
        let generated_variable_collection: BTreeMap<_, _> =
            generated_variable_collection.into_iter().collect();

        assert_eq!(
            serde_json::to_string_pretty(&generated_variable_collection).unwrap(),
            serde_json::to_string_pretty(&expected_variable_collection).unwrap()
        );
    }

    #[test]
    fn test_collect_module_outputs() {
        let claim_modules = get_example_claim_modules();

        // Call the function under test
        let generated_output_collection = collect_module_outputs(&claim_modules);

        let expected_output_collection = {
            let mut map = BTreeMap::new();

            map.extend([
                (
                    "bucket2__bucket_arn".to_string(),
                    TfOutput {
                        name: "bucket_arn".to_string(),
                        value: "".to_string(),
                        description: "ARN of the bucket".to_string(),
                        sensitive: None,
                    },
                ),
                (
                    "bucket2__list_of_strings".to_string(),
                    TfOutput {
                        name: "list_of_strings".to_string(),
                        value: "".to_string(),
                        description: "Made up list of strings".to_string(),
                        sensitive: None,
                    },
                ),
                (
                    "bucket1a__bucket_arn".to_string(),
                    TfOutput {
                        name: "bucket_arn".to_string(),
                        value: "".to_string(),
                        description: "ARN of the bucket".to_string(),
                        sensitive: None,
                    },
                ),
                (
                    "bucket1a__list_of_strings".to_string(),
                    TfOutput {
                        name: "list_of_strings".to_string(),
                        value: "".to_string(),
                        description: "Made up list of strings".to_string(),
                        sensitive: None,
                    },
                ),
            ]);
            map
        };

        // Convert generated_output_collection to BTreeMap for consistent ordering
        let generated_output_collection: BTreeMap<_, _> =
            generated_output_collection.into_iter().collect();

        assert_eq!(
            serde_json::to_string_pretty(&generated_output_collection).unwrap(),
            serde_json::to_string_pretty(&expected_output_collection).unwrap()
        );
    }

    #[test]
    fn test_generate_dependency_map() {
        let claim_modules = get_example_claim_modules();

        let generated_variable_collection = collect_module_variables(&claim_modules);
        let generated_output_collection = collect_module_outputs(&claim_modules);

        // Call the function under test
        let generated_dependency_map =
            generate_dependency_map(&generated_variable_collection, &generated_output_collection)
                .unwrap();

        let expected_dependency_map = {
            let mut map = HashMap::new();
            map.insert(
                "bucket2__bucket_name".to_string(),
                "\"${var.bucket1a__bucket_name}-after\"".to_string(),
            );
            map.insert(
                "bucket2__input_list".to_string(),
                "module.bucket1a.list_of_strings".to_string(),
            );
            map.insert(
                "bucket2__tags".to_string(),
                "{\"Name234\":\"my-s3bucket-bucket2\",\"dependentOn\":\"prefix-${module.bucket1a.bucket_arn}-suffix\"}".to_string(),
            );
            map
        };

        assert_eq!(generated_dependency_map, expected_dependency_map);
    }

    #[test]
    fn test_yaml_json_hcl() {
        let input = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            moduleVersion: 0.1.3-dev+test.10
            region: N/A
            variables:
                bucketName: >-
                    {
                        "Version": "2012-10-17",
                        "Statement": [
                        {
                            "Effect": "Allow",
                            "Action": "s3:ListBucket",
                            "Resource": "{{ S3Bucket::bucket1a::bucketName }}"
                        }
                        ]
                    }
                some_var: 
                    var_after: "{{ S3Bucket::bucket1a::bucketName }}-after"
                    var_before: "{{ S3Bucket::bucket1a::bucketName }}-after"
                    sub_var:
                        var: "{{ S3Bucket::bucket1a::bucketName }}-after"
        "#;

        let input_replaced = input.replace(
            "{{ S3Bucket::bucket1a::bucketName }}",
            r"${var.bucket1a__bucket_name}",
        );

        let deployment_manifest: DeploymentManifest =
            serde_yaml::from_str(&input_replaced).unwrap();

        let val = deployment_manifest
            .spec
            .variables
            .get(serde_yaml::Value::String("bucketName".to_string()))
            .unwrap();

        let string_value = val.as_str().unwrap().to_string();

        let expr = Expression::from(TemplateExpr::QuotedString(string_value));

        let body = hcl::Body::builder()
            .add_block(
                hcl::Block::builder("module")
                    .add_attribute(hcl::Attribute::new("bucket_name", expr))
                    .build(),
            )
            .build();

        let _ = hcl::format::to_string(&body).unwrap();
    }

    #[test]
    fn test_generate_terraform_variables() {
        let claim_modules = get_example_claim_modules();

        let generated_variable_collection = collect_module_variables(&claim_modules);
        let generated_output_collection = collect_module_outputs(&claim_modules);

        let generated_dependency_map =
            generate_dependency_map(&generated_variable_collection, &generated_output_collection)
                .unwrap();
        println!("{:?}", generated_dependency_map);

        let tf_extra_environment_variables = claim_modules
            .iter()
            .flat_map(|(_d, m)| m.tf_extra_environment_variables.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();

        // Call the function under test
        let generated_terraform_variables_string = generate_terraform_variables(
            &generated_variable_collection,
            &generated_dependency_map,
            &tf_extra_environment_variables,
        );

        let expected_terraform_variables_string = r#"
variable "INFRAWEAVE_MODULE_VERSION" {
  type = string
  description = "This is set by environment variables automatically and should not be set in the claim"
  default = ""
}

variable "bucket1a__bucket_name" {
  type = string
  description = "Name of the S3 bucket"
  nullable = false
  sensitive = false
}

variable "bucket1a__input_list" {
  type = list(string)
  description = "Some arbitrary input list"
  nullable = true
  sensitive = false
}

variable "bucket1a__tags" {
  type = map(string)
  default = {
    "AnotherTag" = "something"
    "Test" = "hej"
  }
  description = "Tags to apply to the S3 bucket"
  nullable = true
  sensitive = false
}"#;

        assert_eq!(
            generated_terraform_variables_string,
            expected_terraform_variables_string
        );
    }

    #[test]
    fn test_generate_terraform_outputs() {
        let claim_modules = get_example_claim_modules();

        let generated_variable_collection = collect_module_variables(&claim_modules);
        let generated_output_collection = collect_module_outputs(&claim_modules);

        let generated_dependency_map =
            generate_dependency_map(&generated_variable_collection, &generated_output_collection)
                .unwrap();
        println!("{:?}", generated_dependency_map);

        // Call the function under test
        let generated_terraform_outputs_string =
            generate_terraform_outputs(&generated_output_collection, &generated_dependency_map);

        let expected_terraform_outputs_string = r#"
output "bucket1a__bucket_arn" {
  value = module.bucket1a.bucket_arn
}

output "bucket1a__list_of_strings" {
  value = module.bucket1a.list_of_strings
}

output "bucket2__bucket_arn" {
  value = module.bucket2.bucket_arn
}

output "bucket2__list_of_strings" {
  value = module.bucket2.list_of_strings
}"#;

        assert_eq!(
            generated_terraform_outputs_string,
            expected_terraform_outputs_string
        );
    }

    #[test]
    fn test_generate_terraform_modules() {
        let claim_modules = get_example_claim_modules();

        let generated_variable_collection = collect_module_variables(&claim_modules);
        let generated_module_collection = collect_modules(&claim_modules);
        let generated_output_collection = collect_module_outputs(&claim_modules);

        let generated_dependency_map =
            generate_dependency_map(&generated_variable_collection, &generated_output_collection)
                .unwrap();

        println!("{:?}", generated_module_collection);

        // Call the function under test
        let (generated_terraform_outputs_string, _providers) = generate_terraform_modules(
            &generated_module_collection,
            &generated_variable_collection,
            &generated_dependency_map,
        );

        // Two versions exist (5.81.0 and 5.95.0), ensure the latest is used
        let expected_terraform_outputs_string = r#"
terraform {
  required_providers {    
      aws = {
        source = "hashicorp/aws"
        version = "5.95.0"
      }
  }
}

module "bucket1a" {
  source = "./s3bucket-0.0.21"

  bucket_name = var.bucket1a__bucket_name
  input_list = var.bucket1a__input_list
  tags = var.bucket1a__tags
}

module "bucket2" {
  source = "./s3bucket-0.0.22"

  bucket_name = "${var.bucket1a__bucket_name}-after"
  input_list = module.bucket1a.list_of_strings
  tags = {
  "Name234" = "my-s3bucket-bucket2"
  "dependentOn" = "prefix-${module.bucket1a.bucket_arn}-suffix"
}
  INFRAWEAVE_MODULE_VERSION = var.INFRAWEAVE_MODULE_VERSION
}"#;

        assert_eq!(
            generated_terraform_outputs_string,
            expected_terraform_outputs_string
        );
    }

    #[test]
    fn test_generate_full_terraform_module() {
        let claim_modules = get_example_claim_modules();

        // Call the function under test
        let module_stack_data = generate_full_terraform_module(&claim_modules).unwrap();
        let generated_terraform_module = format!(
            "{}\n{}\n{}",
            module_stack_data.terraform_module_code,
            module_stack_data.terraform_variable_code,
            module_stack_data.terraform_output_code
        );

        // Two versions exist (5.81.0 and 5.95.0), ensure the latest is used
        let expected_terraform_module = r#"
terraform {
  required_providers {    
      aws = {
        source = "hashicorp/aws"
        version = "5.95.0"
      }
  }
}

module "bucket1a" {
  source = "./s3bucket-0.0.21"

  bucket_name = var.bucket1a__bucket_name
  input_list = var.bucket1a__input_list
  tags = var.bucket1a__tags
}

module "bucket2" {
  source = "./s3bucket-0.0.22"

  bucket_name = "${var.bucket1a__bucket_name}-after"
  input_list = module.bucket1a.list_of_strings
  tags = {
  "Name234" = "my-s3bucket-bucket2"
  "dependentOn" = "prefix-${module.bucket1a.bucket_arn}-suffix"
}
  INFRAWEAVE_MODULE_VERSION = var.INFRAWEAVE_MODULE_VERSION
}

variable "INFRAWEAVE_MODULE_VERSION" {
  type = string
  description = "This is set by environment variables automatically and should not be set in the claim"
  default = ""
}

variable "bucket1a__bucket_name" {
  type = string
  description = "Name of the S3 bucket"
  nullable = false
  sensitive = false
}

variable "bucket1a__input_list" {
  type = list(string)
  description = "Some arbitrary input list"
  nullable = true
  sensitive = false
}

variable "bucket1a__tags" {
  type = map(string)
  default = {
    "AnotherTag" = "something"
    "Test" = "hej"
  }
  description = "Tags to apply to the S3 bucket"
  nullable = true
  sensitive = false
}

output "bucket1a__bucket_arn" {
  value = module.bucket1a.bucket_arn
}

output "bucket1a__list_of_strings" {
  value = module.bucket1a.list_of_strings
}

output "bucket2__bucket_arn" {
  value = module.bucket2.bucket_arn
}

output "bucket2__list_of_strings" {
  value = module.bucket2.list_of_strings
}"#;

        assert_eq!(generated_terraform_module, expected_terraform_module);
    }

    #[test]
    fn test_validate_claim_modules_valid() {
        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket2
                    Environment: "dev"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let claim_modules = [(
            deployment_manifest_bucket2,
            ModuleResp {
                s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
                oci_artifact_set: None,
                track: "dev".to_string(),
                track_version: "dev#000.000.021".to_string(),
                version: "0.0.21".to_string(),
                timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
                module_name: "S3Bucket".to_string(),
                module_type: "module".to_string(),
                module: "s3bucket".to_string(),
                description: "Some description...".to_string(),
                reference: "".to_string(),
                manifest: ModuleManifest {
                    metadata: Metadata {
                        name: "metadata".to_string(),
                    },
                    api_version: "infraweave.io/v1".to_string(),
                    kind: "Module".to_string(),
                    spec: ModuleSpec {
                        module_name: "S3Bucket".to_string(),
                        version: Some("0.0.21".to_string()),
                        description: "Some description...".to_string(),
                        reference: "".to_string(),
                        examples: None,
                        cpu: None,
                        memory: None,
                        providers: vec![Provider {
                            name: "aws-v5-default".to_string(),
                        }],
                    },
                },
                tf_outputs: vec![],
                tf_required_providers: vec![],
                tf_lock_providers: vec![],
                tf_variables: vec![
                    TfVariable {
                        name: "bucket_name".to_string(),
                        default: None,
                        description: "Name of the S3 bucket".to_string(),
                        _type: Value::String("string".to_string()),
                        nullable: false,
                        sensitive: false,
                    },
                    TfVariable {
                        _type: Value::String("map(string)".to_string()),
                        name: "tags".to_string(),
                        description: "Tags to apply to the S3 bucket".to_string(),
                        default: serde_json::from_value(
                            serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                        )
                        .unwrap(),
                        nullable: true,
                        sensitive: false,
                    },
                ],
                tf_extra_environment_variables: vec![],
                stack_data: None,
                version_diff: None,
                cpu: get_default_cpu(),
                memory: get_default_memory(),
                tf_providers: vec![example_provider_aws()],
                deprecated: false,
                deprecated_message: None,
                ..Default::default()
            },
        )];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_ok(), true);
    }

    #[test]
    fn test_validate_stack_name_valid() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Stack
        metadata:
            name: webpagerunner
        spec:
            stackName: WebpageRunner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_name(&stack_manifest);
        assert_eq!(result.is_ok(), true);
    }

    #[test]
    fn test_validate_stack_name_invalid() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Stack
        metadata:
            name: webpage-runner
        spec:
            stackName: WebpageRunner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_name(&stack_manifest);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_stack_name_invalid_must_be_lowercase_identical() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Stack
        metadata:
            name: runner
        spec:
            stackName: WebpageRunner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_name(&stack_manifest);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_stack_kind_valid() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Stack
        metadata:
            name: webpagerunner
        spec:
            stackName: WebpageRunner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_kind(&stack_manifest);
        assert_eq!(result.is_ok(), true);
    }

    #[test]
    fn test_validate_stack_kind_invalid() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Module
        metadata:
            name: webpagerunner
        spec:
            stackName: WebpageRunner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_kind(&stack_manifest);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_stack_name_must_start_with_uppercase() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Stack
        metadata:
            name: webpagerunner
        spec:
            stackName: webpageRunner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_name(&stack_manifest);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_stack_name_must_be_alphanumeric() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Stack
        metadata:
            name: webpage-runner
        spec:
            stackName: Webpage-Runner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_name(&stack_manifest);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_stack_name_must_be_alphanumeric_no_underscore() {
        let yaml_manifest = r#"
        apiVersion: infraweave.io/v1
        kind: Stack
        metadata:
            name: webpage_runner
        spec:
            stackName: Webpage_Runner
            version: 0.2.1
            reference: https://github.com/your-org/webpage-runner
            description: "Webpage runner description here..."
        "#;
        let stack_manifest: StackManifest = serde_yaml::from_str(yaml_manifest).unwrap();

        let result = validate_stack_name(&stack_manifest);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_stack_module_claim_valid() {
        let yaml_manifest_bucket = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: s3bucket
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
        "#;
        let deployment_manifest_bucket: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket).unwrap();

        let result = validate_stack_module_claim_name(&deployment_manifest_bucket);
        assert_eq!(result.is_ok(), true);
    }

    #[test]
    fn test_validate_stack_module_claim_name_should_be_lowercase_alphanumeric() {
        let yaml_manifest_bucket = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: s3-bucket
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
        "#;
        let deployment_manifest_bucket: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket).unwrap();

        let result = validate_stack_module_claim_name(&deployment_manifest_bucket);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_stack_module_claim_invalid_region() {
        let yaml_manifest_bucket = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: s3bucket
        spec:
            region: eu-west-1
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
        "#;
        let deployment_manifest_bucket: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket).unwrap();

        let result = validate_stack_module_claim_region_is_na(&deployment_manifest_bucket);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_claim_modules_namespace_should_not_be_set() {
        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
            namespace: this-should-not-be-set-in-claim-for-stack
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket2
                    Environment: "dev"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let claim_modules = [(
            deployment_manifest_bucket2,
            ModuleResp {
                s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
                oci_artifact_set: None,
                track: "dev".to_string(),
                track_version: "dev#000.000.021".to_string(),
                version: "0.0.21".to_string(),
                timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
                module_name: "S3Bucket".to_string(),
                module_type: "module".to_string(),
                module: "s3bucket".to_string(),
                description: "Some description...".to_string(),
                reference: "".to_string(),
                manifest: ModuleManifest {
                    metadata: Metadata {
                        name: "metadata".to_string(),
                    },
                    api_version: "infraweave.io/v1".to_string(),
                    kind: "Module".to_string(),
                    spec: ModuleSpec {
                        module_name: "S3Bucket".to_string(),
                        version: Some("0.0.21".to_string()),
                        description: "Some description...".to_string(),
                        reference: "".to_string(),
                        examples: None,
                        cpu: None,
                        memory: None,
                        providers: vec![Provider {
                            name: "aws-v5-default".to_string(),
                        }],
                    },
                },
                tf_outputs: vec![],
                tf_required_providers: vec![],
                tf_lock_providers: vec![],
                tf_variables: vec![
                    TfVariable {
                        name: "bucket_name".to_string(),
                        default: None,
                        description: "Name of the S3 bucket".to_string(),
                        _type: Value::String("string".to_string()),
                        nullable: false,
                        sensitive: false,
                    },
                    TfVariable {
                        _type: Value::String("map(string)".to_string()),
                        name: "tags".to_string(),
                        description: "Tags to apply to the S3 bucket".to_string(),
                        default: serde_json::from_value(
                            serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                        )
                        .unwrap(),
                        nullable: true,
                        sensitive: false,
                    },
                ],
                tf_extra_environment_variables: vec![],
                stack_data: None,
                version_diff: None,
                cpu: get_default_cpu(),
                memory: get_default_memory(),
                tf_providers: vec![example_provider_aws()],
                deprecated: false,
                deprecated_message: None,
                ..Default::default()
            },
        )];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_claim_modules_duplicate_claim_names() {
        let yaml_manifest_bucket1 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket1
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
        "#;
        let deployment_manifest_bucket1: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1).unwrap();

        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-other-name"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let yaml_manifest_bucket3 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name-duplicate"
        "#;
        let deployment_manifest_bucket3: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket3).unwrap();

        let module_bucket_0_0_21 = ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![
                TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                TfVariable {
                    _type: Value::String("map(string)".to_string()),
                    name: "tags".to_string(),
                    description: "Tags to apply to the S3 bucket".to_string(),
                    default: serde_json::from_value(
                        serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                    )
                    .unwrap(),
                    nullable: true,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_bucket1, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket2, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket3, module_bucket_0_0_21.clone()),
        ];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_ok(), false); // Should fail because the claim name bucket2 is defined twice
        let error = result.unwrap_err();
        if let ModuleError::DuplicateClaimNames(duplicate_name) = error {
            assert_eq!(duplicate_name, "bucket2");
        } else {
            panic!("Unexpected error variant: {:?}", error);
        }
    }

    #[test]
    fn test_validate_claim_modules_multiple_with_dependency_missing_output_variable() {
        let yaml_manifest_bucket1 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket1a
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket1
        "#;
        let deployment_manifest_bucket1: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1).unwrap();

        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket2
                    dependentOn: "prefix-{{ S3Bucket::bucket1a::bucketArn }}-suffix"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let module_bucket_0_0_21 = ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![
                TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                TfVariable {
                    _type: Value::String("map(string)".to_string()),
                    name: "tags".to_string(),
                    description: "Tags to apply to the S3 bucket".to_string(),
                    default: serde_json::from_value(
                        serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                    )
                    .unwrap(),
                    nullable: true,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_bucket1, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket2, module_bucket_0_0_21.clone()),
        ];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_ok(), false); // Should fail because bucketArn is not defined in the module_bucket_0_0_21 output
        let error = result.unwrap_err();
        if let ModuleError::StackClaimReferenceNotFound(
            source_claim,
            kind_ref,
            claim_ref,
            variable_ref,
        ) = error
        {
            assert_eq!(source_claim, "bucket2");
            assert_eq!(kind_ref, "S3Bucket");
            assert_eq!(claim_ref, "bucket1a");
            assert_eq!(variable_ref, "bucketArn".to_string());
        } else {
            panic!("Unexpected error variant: {:?}", error);
        }
    }

    #[test]
    fn test_validate_claim_modules_multiple_with_dependency_missing_output_kind() {
        let yaml_manifest_bucket1 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket1a
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket1
        "#;
        let deployment_manifest_bucket1: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1).unwrap();

        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket2
                    dependentOn: "prefix-{{ UnknownKind::bucket1a::bucketName }}-suffix"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let module_bucket_0_0_21 = ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![
                TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                TfVariable {
                    _type: Value::String("map(string)".to_string()),
                    name: "tags".to_string(),
                    description: "Tags to apply to the S3 bucket".to_string(),
                    default: serde_json::from_value(
                        serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                    )
                    .unwrap(),
                    nullable: true,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_bucket1, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket2, module_bucket_0_0_21.clone()),
        ];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_ok(), false); // Should fail because the kind UnknownKind is not a kind used in the stack
        let error = result.unwrap_err();
        if let ModuleError::StackClaimReferenceNotFound(
            source_claim,
            kind_ref,
            claim_ref,
            variable_ref,
        ) = error
        {
            assert_eq!(source_claim, "bucket2");
            assert_eq!(kind_ref, "UnknownKind");
            assert_eq!(claim_ref, "bucket1a");
            assert_eq!(variable_ref, "bucketName".to_string());
        } else {
            panic!("Unexpected error variant: {:?}", error);
        }
    }

    #[test]
    fn test_validate_claim_modules_multiple_with_dependency_correct_output() {
        let yaml_manifest_bucket1 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket1a
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket1
        "#;
        let deployment_manifest_bucket1: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1).unwrap();

        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket2
                    dependentOn: "prefix-{{ S3Bucket::bucket1a::bucketArn }}-suffix"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let module_bucket_0_0_21 = ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![TfOutput {
                name: "bucket_arn".to_string(),
                value: "".to_string(),
                description: "ARN of the bucket".to_string(),
                sensitive: None,
            }],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![
                TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                TfVariable {
                    _type: Value::String("map(string)".to_string()),
                    name: "tags".to_string(),
                    description: "Tags to apply to the S3 bucket".to_string(),
                    default: serde_json::from_value(
                        serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                    )
                    .unwrap(),
                    nullable: true,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_bucket1, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket2, module_bucket_0_0_21.clone()),
        ];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_ok(), true);
    }

    #[test]
    fn test_validate_claim_modules_multiple_with_self_reference() {
        let yaml_manifest_bucket1 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket1a
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket1
        "#;
        let deployment_manifest_bucket1: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1).unwrap();

        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                tags:
                    Name234: my-s3bucket-bucket2
                    dependentOn: "prefix-{{ S3Bucket::bucket2::bucketArn }}-suffix"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let module_bucket_0_0_21 = ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![TfOutput {
                name: "bucket_arn".to_string(),
                value: "".to_string(),
                description: "ARN of the bucket".to_string(),
                sensitive: None,
            }],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![
                TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                TfVariable {
                    _type: Value::String("map(string)".to_string()),
                    name: "tags".to_string(),
                    description: "Tags to apply to the S3 bucket".to_string(),
                    default: serde_json::from_value(
                        serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                    )
                    .unwrap(),
                    nullable: true,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_bucket1, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket2, module_bucket_0_0_21.clone()),
        ];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_ok(), false); // Should fail because of self referencing dependency in bucket2
        let error = result.unwrap_err();
        if let ModuleError::SelfReferencingClaim(kind, claim, ref_field) = error {
            assert_eq!(kind, "S3Bucket");
            assert_eq!(claim, "bucket2");
            assert_eq!(ref_field, "bucketArn".to_string());
        } else {
            panic!("Unexpected error variant: {:?}", error);
        }
    }

    #[test]
    fn test_validate_claim_modules_multiple_with_circular_dependency() {
        let yaml_manifest_bucket1 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket1
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-bucket-name-1"
                tags:
                    Name234: my-s3bucket-bucket1
                    dependentOn: "prefix-{{ S3Bucket::bucket3::bucketArn }}-suffix"
        "#;
        let deployment_manifest_bucket1: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1).unwrap();

        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-bucket-name-2"
                tags:
                    Name234: my-s3bucket-bucket2
                    dependentOn: "prefix-{{ S3Bucket::bucket1::bucketArn }}-suffix"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let yaml_manifest_bucket3 = r#"
            apiVersion: infraweave.io/v1
            kind: S3Bucket
            metadata:
                name: bucket3
            spec:
                region: N/A
                moduleVersion: 0.0.21
                variables:
                    bucketName: "some-bucket-name-3"
                    tags:
                        Name234: my-s3bucket-bucket3
                        dependentOn: "prefix-{{ S3Bucket::bucket2::bucketArn }}-suffix"
            "#;
        let deployment_manifest_bucket3: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket3).unwrap();

        let yaml_manifest_bucket4 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket4
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-bucket-name-4"
                tags:
                    Name234: my-s3bucket-bucket4
                    dependentOn: "prefix-{{ S3Bucket::bucket2::bucketArn }}-suffix"
        "#;
        let deployment_manifest_bucket4: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket4).unwrap();

        let module_bucket_0_0_21 = ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![TfOutput {
                name: "bucket_arn".to_string(),
                value: "".to_string(),
                description: "ARN of the bucket".to_string(),
                sensitive: None,
            }],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![
                TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                TfVariable {
                    _type: Value::String("map(string)".to_string()),
                    name: "tags".to_string(),
                    description: "Tags to apply to the S3 bucket".to_string(),
                    default: serde_json::from_value(
                        serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                    )
                    .unwrap(),
                    nullable: true,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_bucket1, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket2, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket3, module_bucket_0_0_21.clone()),
            (deployment_manifest_bucket4, module_bucket_0_0_21.clone()),
        ];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_ok(), false); // Should fail because of circular dependency
        let error = result.unwrap_err();
        if let ModuleError::CircularDependency(circular_dependencies) = error {
            assert_eq!(circular_dependencies.len(), 3);
            assert_eq!(circular_dependencies.contains(&"bucket1".to_string()), true);
            assert_eq!(circular_dependencies.contains(&"bucket2".to_string()), true);
            assert_eq!(circular_dependencies.contains(&"bucket3".to_string()), true);
        } else {
            panic!("Unexpected error variant: {:?}", error);
        }
    }

    #[test]
    fn test_validate_claim_modules_ec2_vpc_dependency_correct_output() {
        // VPC deployment manifest YAML
        let yaml_manifest_vpc = r#"
    apiVersion: infraweave.io/v1
    kind: VPC
    metadata:
      name: vpc1
    spec:
      region: N/A
      moduleVersion: 0.0.1
      variables:
        cidr: "10.0.0.0/16"
    "#;
        let deployment_manifest_vpc: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_vpc).unwrap();

        // EC2 deployment manifest YAML
        let yaml_manifest_ec2 = r#"
    apiVersion: infraweave.io/v1
    kind: EC2
    metadata:
      name: ec2instance
    spec:
      region: N/A
      moduleVersion: 0.0.1
      variables:
        instanceType: "t2.micro"
        vpcId: "{{ VPC::vpc1::vpcId }}"
    "#;
        let deployment_manifest_ec2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_ec2).unwrap();

        // ModuleResp for the VPC.
        // Note: It must include an output named "vpc_id" (i.e. vpcId becomes vpc_id)
        let module_vpc = ModuleResp {
            s3_key: "vpc/vpc-0.0.1.zip".to_string(),
            oci_artifact_set: None,
            track: "prod".to_string(),
            track_version: "prod#000.000.001".to_string(),
            version: "0.0.1".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "VPC".to_string(),
            module_type: "module".to_string(),
            module: "vpc".to_string(),
            description: "VPC Module".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "vpc-metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "VPC".to_string(),
                    version: Some("0.0.1".to_string()),
                    description: "VPC module description".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![TfOutput {
                name: "vpc_id".to_string(),
                value: "".to_string(),
                description: "VPC Identifier".to_string(),
                sensitive: None,
            }],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![TfVariable {
                name: "cidr".to_string(),
                default: Some(serde_json::json!("10.0.0.0/16")),
                description: "CIDR block".to_string(),
                _type: Value::String("string".to_string()),
                nullable: false,
                sensitive: false,
            }],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        // ModuleResp for the EC2 instance.
        let module_ec2 = ModuleResp {
            s3_key: "ec2/ec2-0.0.1.zip".to_string(),
            oci_artifact_set: None,
            track: "prod".to_string(),
            track_version: "prod#000.000.001".to_string(),
            version: "0.0.1".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "EC2".to_string(),
            module_type: "module".to_string(),
            module: "ec2".to_string(),
            description: "EC2 Module".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "ec2-metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "EC2".to_string(),
                    version: Some("0.0.1".to_string()),
                    description: "EC2 module description".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![
                TfVariable {
                    name: "instance_type".to_string(),
                    default: Some(serde_json::json!("t2.micro")),
                    description: "EC2 instance type".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                TfVariable {
                    name: "vpc_id".to_string(),
                    default: None,
                    description: "VPC ID for the EC2 instance".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_vpc, module_vpc),
            (deployment_manifest_ec2, module_ec2),
        ];

        let result = validate_claim_modules(&claim_modules);
        // Since the dependency in EC2 ("{{ VPC::vpc1::vpcId }}") is satisfied by VPC's output "vpc_id",
        // the validation should pass.
        assert_eq!(result.is_ok(), true);
    }

    #[test]
    fn test_validate_claim_modules_nonexisting_variable() {
        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                someVariableThatDoesNotExist: "some-value"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let claim_modules = [(
            deployment_manifest_bucket2,
            ModuleResp {
                s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
                oci_artifact_set: None,
                track: "dev".to_string(),
                track_version: "dev#000.000.021".to_string(),
                version: "0.0.21".to_string(),
                timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
                module_name: "S3Bucket".to_string(),
                module_type: "module".to_string(),
                module: "s3bucket".to_string(),
                description: "Some description...".to_string(),
                reference: "".to_string(),
                manifest: ModuleManifest {
                    metadata: Metadata {
                        name: "metadata".to_string(),
                    },
                    api_version: "infraweave.io/v1".to_string(),
                    kind: "Module".to_string(),
                    spec: ModuleSpec {
                        module_name: "S3Bucket".to_string(),
                        version: Some("0.0.21".to_string()),
                        description: "Some description...".to_string(),
                        reference: "".to_string(),
                        examples: None,
                        cpu: None,
                        memory: None,
                        providers: vec![Provider {
                            name: "aws-v5-default".to_string(),
                        }],
                    },
                },
                tf_outputs: vec![],
                tf_required_providers: vec![],
                tf_lock_providers: vec![],
                tf_variables: vec![TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                }],
                tf_extra_environment_variables: vec![],
                stack_data: None,
                version_diff: None,
                cpu: get_default_cpu(),
                memory: get_default_memory(),
                tf_providers: vec![example_provider_aws()],
                deprecated: false,
                deprecated_message: None,
                ..Default::default()
            },
        )];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_err(), true);
    }

    #[test]
    fn test_validate_claim_modules_nonexisting_variable_wrongcase() {
        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucket_name: "some-name"
        "#;
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let claim_modules = [(
            deployment_manifest_bucket2,
            ModuleResp {
                s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
                oci_artifact_set: None,
                track: "dev".to_string(),
                track_version: "dev#000.000.021".to_string(),
                version: "0.0.21".to_string(),
                timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
                module_name: "S3Bucket".to_string(),
                module_type: "module".to_string(),
                module: "s3bucket".to_string(),
                description: "Some description...".to_string(),
                reference: "".to_string(),
                manifest: ModuleManifest {
                    metadata: Metadata {
                        name: "metadata".to_string(),
                    },
                    api_version: "infraweave.io/v1".to_string(),
                    kind: "Module".to_string(),
                    spec: ModuleSpec {
                        module_name: "S3Bucket".to_string(),
                        version: Some("0.0.21".to_string()),
                        description: "Some description...".to_string(),
                        reference: "".to_string(),
                        examples: None,
                        cpu: None,
                        memory: None,
                        providers: vec![Provider {
                            name: "aws-v5-default".to_string(),
                        }],
                    },
                },
                tf_outputs: vec![],
                tf_required_providers: vec![],
                tf_lock_providers: vec![],
                tf_variables: vec![TfVariable {
                    name: "bucket_name".to_string(),
                    default: None,
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                }],
                tf_extra_environment_variables: vec![],
                stack_data: None,
                version_diff: None,
                cpu: get_default_cpu(),
                memory: get_default_memory(),
                tf_providers: vec![example_provider_aws()],
                deprecated: false,
                deprecated_message: None,
                ..Default::default()
            },
        )];

        let result = validate_claim_modules(&claim_modules);
        assert_eq!(result.is_err(), true); // it is expecting camelCase, however it is entered as snake_case
    }

    #[test]
    fn test_validate_claim_modules_provider_variable_not_allowed_on_stack_module_claim() {
        // Provider variables (e.g. assumeRoleArn, configured on the Terraform provider block)
        // must only be settable at the Stack root level. A module claim used inside a Stack
        // must not be able to set a provider variable directly - only its own module (tf)
        // variables should be accepted.
        //
        // The stack has two module claims: bucket1a is a normal, valid claim, while bucket2
        // illegally sets a provider variable. This shows that the restriction must apply
        // per-claim, regardless of what other claims are in the stack.
        let yaml_manifest_bucket1a = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket1a
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-other-name"
        "#;
        let yaml_manifest_bucket2 = r#"
        apiVersion: infraweave.io/v1
        kind: S3Bucket
        metadata:
            name: bucket2
        spec:
            region: N/A
            moduleVersion: 0.0.21
            variables:
                bucketName: "some-name"
                assumeRoleArn: "arn:aws:iam::123456789012:role/example"
        "#;
        let deployment_manifest_bucket1a: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1a).unwrap();
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        let mut provider = example_provider_aws();
        provider.tf_variables = vec![TfVariable {
            name: "assume_role_arn".to_string(),
            default: None,
            description: "IAM role to assume for the AWS provider".to_string(),
            _type: Value::String("string".to_string()),
            nullable: false,
            sensitive: false,
        }];

        let module = ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![],
            tf_required_providers: vec![],
            tf_lock_providers: vec![],
            tf_variables: vec![TfVariable {
                name: "bucket_name".to_string(),
                default: None,
                description: "Name of the S3 bucket".to_string(),
                _type: Value::String("string".to_string()),
                nullable: false,
                sensitive: false,
            }],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![provider],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        };

        let claim_modules = [
            (deployment_manifest_bucket1a, module.clone()),
            (deployment_manifest_bucket2, module),
        ];

        let result = validate_claim_modules(&claim_modules);
        // Desired behavior: a provider variable set on a module claim inside a Stack
        // should be rejected, since it is only available as a root/stack-level variable.
        assert_eq!(
            result.is_err(),
            true,
            "Expected provider variable 'assumeRoleArn' to be rejected on a stack module claim, but it was accepted: {:?}",
            result
        );
    }

    fn get_example_claim_modules() -> Vec<(DeploymentManifest, ModuleResp)> {
        let yaml_manifest_bucket1a = r#"
    apiVersion: infraweave.io/v1
    kind: S3Bucket
    metadata:
        name: bucket1a
    spec:
        region: N/A
        moduleVersion: 0.0.21
        variables: {}
    "#;

        let yaml_manifest_bucket2 = r#"
    apiVersion: infraweave.io/v1
    kind: S3Bucket
    metadata:
        name: bucket2
    spec:
        region: N/A
        moduleVersion: 0.0.22
        variables:
            bucketName: "{{ S3Bucket::bucket1a::bucketName }}-after"
            inputList: "{{ S3Bucket::bucket1a::listOfStrings }}"
            tags:
                Name234: my-s3bucket-bucket2
                dependentOn: "prefix-{{ S3Bucket::bucket1a::bucketArn }}-suffix"
    "#;

        // Parse the YAML manifests into DeploymentManifest structures
        let deployment_manifest_bucket1a: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket1a).unwrap();
        let deployment_manifest_bucket2: DeploymentManifest =
            serde_yaml::from_str(yaml_manifest_bucket2).unwrap();

        // Define ModuleResp instances for each manifest
        let s3bucket_module = s3bucket_module();

        // Create a vector of (DeploymentManifest, ModuleResp) tuples
        let claim_modules = vec![
            (deployment_manifest_bucket1a.clone(), s3bucket_module),
            (
                deployment_manifest_bucket2.clone(),
                s3bucket_module_upgraded(),
            ),
        ];
        claim_modules
    }

    fn s3bucket_module() -> ModuleResp {
        ModuleResp {
            s3_key: "s3bucket/s3bucket-0.0.21.zip".to_string(),
            oci_artifact_set: None,
            track: "dev".to_string(),
            track_version: "dev#000.000.021".to_string(),
            version: "0.0.21".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            module_name: "S3Bucket".to_string(),
            module_type: "module".to_string(),
            module: "s3bucket".to_string(),
            description: "Some description...".to_string(),
            reference: "https://github.com/infreweave-io/modules/s3bucket".to_string(),
            manifest: ModuleManifest {
                metadata: Metadata {
                    name: "metadata".to_string(),
                },
                api_version: "infraweave.io/v1".to_string(),
                kind: "Module".to_string(),
                spec: ModuleSpec {
                    module_name: "S3Bucket".to_string(),
                    version: Some("0.0.21".to_string()),
                    description: "Some description...".to_string(),
                    reference: "https://github.com/infreweave-io/modules/s3bucket".to_string(),
                    examples: None,
                    cpu: None,
                    memory: None,
                    providers: vec![Provider {
                        name: "aws-v5-default".to_string(),
                    }],
                },
            },
            tf_outputs: vec![
                TfOutput {
                    name: "bucket_arn".to_string(),
                    description: "ARN of the bucket".to_string(),
                    value: "".to_string(),
                    sensitive: None,
                },
                TfOutput {
                    name: "list_of_strings".to_string(),
                    description: "Made up list of strings".to_string(),
                    value: "".to_string(),
                    sensitive: None,
                },
                // TfOutput { name: "region".to_string(), description: "".to_string(), value: "".to_string() },
                // TfOutput { name: "sse_algorithm".to_string(), description: "".to_string(), value: "".to_string() },
            ],
            tf_required_providers: vec![TfRequiredProvider {
                name: "aws".to_string(),
                source: "hashicorp/aws".to_string(),
                version: "~> 5.0".to_string(),
            }],
            tf_lock_providers: vec![TfLockProvider {
                source: "hashicorp/aws".to_string(),
                version: "5.81.0".to_string(),
            }],
            tf_variables: vec![
                TfVariable {
                    default: None,
                    name: "bucket_name".to_string(),
                    description: "Name of the S3 bucket".to_string(),
                    _type: Value::String("string".to_string()),
                    nullable: false,
                    sensitive: false,
                },
                // TfVariable { default: None, name: "enable_acl".to_string(), description: "Enable ACL for the S3 bucket".to_string()), _type: Value::Bool(false), nullable: Some(false), sensitive: false },
                TfVariable {
                    _type: Value::String("map(string)".to_string()),
                    name: "tags".to_string(),
                    description: "Tags to apply to the S3 bucket".to_string(),
                    default: serde_json::from_value(
                        serde_json::json!({"Test": "hej", "AnotherTag": "something"}),
                    )
                    .unwrap(),
                    nullable: true,
                    sensitive: false,
                },
                TfVariable {
                    default: None,
                    name: "input_list".to_string(),
                    description: "Some arbitrary input list".to_string(),
                    _type: Value::String("list(string)".to_string()),
                    nullable: true,
                    sensitive: false,
                },
            ],
            tf_extra_environment_variables: vec![],
            stack_data: None,
            version_diff: None,
            cpu: get_default_cpu(),
            memory: get_default_memory(),
            tf_providers: vec![example_provider_aws()],
            deprecated: false,
            deprecated_message: None,
            ..Default::default()
        }
    }

    fn s3bucket_module_upgraded() -> ModuleResp {
        let mut module = s3bucket_module();
        module.version = "0.0.22".to_string();
        module.s3_key = "s3bucket/s3bucket-0.0.22.zip".to_string();
        module.manifest.spec.version = Some("0.0.22".to_string());
        module.tf_required_providers = vec![TfRequiredProvider {
            name: "aws".to_string(),
            source: "hashicorp/aws".to_string(),
            version: "~> 5.0".to_string(),
        }];
        module.tf_lock_providers = vec![TfLockProvider {
            source: "hashicorp/aws".to_string(),
            version: "5.95.0".to_string(),
        }];
        module.tf_extra_environment_variables = vec!["INFRAWEAVE_MODULE_VERSION".to_string()];
        module
    }

    fn example_provider_aws() -> ProviderResp {
        ProviderResp {
            name: "aws-5-default".to_string(),
            timestamp: "2024-10-10T22:23:14.368+02:00".to_string(),
            description: "Some description...".to_string(),
            reference: "https://github.com/infraweave-io/providers/aws-5-default".to_string(),
            version: ">= 5.81.0, < 6.0.0".to_string(),
            s3_key: "s3bucket/providers/aws-5-default-5.81.0.zip".to_string(),
            manifest: ProviderManifest {
                metadata: ProviderMetaData {
                    name: "aws-5-default".to_string(),
                },
                api_version: "1".to_string(),
                kind: "Provider".to_string(),
                spec: ProviderSpec {
                    provider: "aws".to_string(),
                    alias: None,
                    version: Some("0.0.1".to_string()),
                    description: "".to_string(),
                    reference: "".to_string(),
                },
            },
            tf_variables: Vec::with_capacity(0),
            tf_extra_environment_variables: Vec::with_capacity(0),
            ..Default::default()
        }
    }
}
