use anyhow::{anyhow, Result};
use base64::engine::general_purpose::STANDARD as base64;
use base64::Engine;
use env_defs::{
    get_module_identifier, Casings, CloudProvider, DeploymentManifest, DeploymentMetadata,
    DeploymentSpec, ModuleManifest, ModuleResp, ModuleVersionDiff, OciArtifactSet, ProviderResp,
    TfLockProvider, TfOutput, TfVariable,
};
use env_utils::{
    convert_module_example_variables_to_camel_case, copy_dir_recursive,
    get_providers_from_lockfile, get_terraform_lockfile, get_tf_required_providers_from_tf_files,
    get_timestamp, merge_json_dicts, read_tf_from_zip, run_terraform_provider_lock, semver_parse,
    semver_parse_without_build, tempdir, validate_module_schema, validate_tf_backend_not_set,
    validate_tf_extra_environment_variables, verify_output_name_roundtrip,
    verify_required_variables_are_set, verify_variable_claim_casing,
    verify_variable_existence_and_type, verify_variable_name_roundtrip, zero_pad_semver,
};
use futures::stream::{self, StreamExt};

use hcl::expr::Variable;
use hcl::{Block, Body};
use log::{debug, info, warn};
use std::collections::HashMap;
use std::{cmp::Ordering, path::Path};

use crate::logic::api_provider::upload_provider_cache;
use crate::logic::tf_input_resolver::TfInputResolver;
use crate::logic::tf_provider_mgmt::TfProviderMgmt;
use crate::logic::tf_root_module::{module_block, providers, variables};
use crate::{
    errors::ModuleError,
    interface::GenericCloudHandler,
    logic::{
        api_infra::{get_default_cpu, get_default_memory},
        utils::{ensure_track_matches_version, ModuleType},
    },
};
use uuid::Uuid;

pub async fn build_module(
    handler: &GenericCloudHandler,
    manifest_path: &str,
    generate_sbom: bool,
) -> Result<(ModuleResp, Vec<u8>), ModuleError> {
    let module_yaml_path = Path::new(manifest_path).join("module.yaml");
    let manifest = tokio::fs::read_to_string(&module_yaml_path)
        .await
        .expect("Failed to read module manifest file");

    let mut module_yaml =
        serde_yaml::from_str::<ModuleManifest>(&manifest).expect("Failed to parse module manifest");

    module_yaml
        .validate_all()
        .map_err(ModuleError::ValidationError)?;

    // let temp_dir = unzip_to_tempdir(zip_file).unwrap(); // TODO: no need to save to disk as intermeditary step
    let identifier = Uuid::now_v7().as_simple().to_string();
    let module_format = format!("{}-{}", module_yaml.spec.module_name.clone(), identifier);
    let temp_dir = tempdir().map_err(|e| anyhow!(e))?;
    let temp_dir_path = temp_dir.path();
    let module_dir = temp_dir_path.join(module_format.clone());
    // copy manifest_path to temp_dir
    copy_dir_recursive(Path::new(manifest_path), &*module_dir)
        .map_err(|e| anyhow!(e))
        .expect("Unable to copy src to build dir");
    info!(
        "Copied module at {} to {}",
        manifest_path,
        module_dir.to_str().unwrap()
    );

    // Use write_module_to_path to prepare the module
    write_module_to_path(
        temp_dir_path,
        &module_dir,
        handler,
        module_yaml.clone(),
        &format!("./{}", &module_format.clone()),
    )
    .await?;

    let lock_result = run_terraform_provider_lock(&temp_dir_path, generate_sbom).await?; // runs docker

    tokio::fs::write(
        temp_dir_path.join(".terraform.lock.hcl"),
        &lock_result.lockfile,
    )
    .await
    .map_err(|e| ModuleError::Other(anyhow!("Unable to write lock-file to root: {}", e)))?;
    tokio::fs::write(
        module_dir.join(".terraform.lock.hcl"),
        &lock_result.lockfile,
    )
    .await
    .expect("Unable to write lock-file to module");

    if let Some(sbom) = &lock_result.sbom {
        tokio::fs::write("providers-sbom.json", sbom)
            .await
            .expect("Unable to write SBOM file");
        println!("Generated providers SBOM: providers-sbom.json");
    }

    let zip_file = match env_utils::get_zip_file(Path::new(temp_dir_path), &module_yaml_path).await
    {
        Ok(zip_file) => zip_file,
        Err(error) => {
            return Err(ModuleError::ZipError(error.to_string()));
        }
    };

    // Read the variables from the generated module
    let module_tf_content = env_utils::read_tf_directory(&module_dir).unwrap();
    let mut module_inputs: Vec<Block> = Vec::new();
    hcl::parse(&module_tf_content)
        .unwrap()
        .blocks()
        .filter(|b| b.identifier() == "variable")
        .for_each(|new_block| {
            module_inputs.push(new_block.clone());
        });

    let tf_content = read_tf_from_zip(&zip_file).unwrap(); // Get all .tf-files concatenated into a single string

    match validate_tf_backend_not_set(&tf_content) {
        std::result::Result::Ok(_) => (),
        Err(error) => {
            println!("{}", error);
            std::process::exit(1);
        }
    }
    let tf_providers: Vec<ProviderResp> = get_providers_for_module(handler, &module_yaml).await?;
    if tf_providers.is_empty() {
        return Err(ModuleError::NoProvidersDefined(
            module_yaml.metadata.name.clone(),
        ));
    }

    let tf_provider_variables = tf_providers
        .iter()
        .flat_map(|provider| provider.tf_variables.clone())
        .collect::<Vec<TfVariable>>();

    match get_terraform_lockfile(&zip_file) {
        Ok(_) => {
            println!("Lock file exists, that's greate!");
        }
        Err(error) => {
            return Err(ModuleError::TerraformNoLockfile(error));
        }
    }

    match validate_module_schema(&manifest) {
        Ok(_) => (),
        Err(error) => {
            return Err(ModuleError::InvalidModuleSchema(error.to_string()));
        }
    }

    let _tf_variables = module_inputs
        .iter()
        .map(|block| TfVariable::try_from(block))
        .collect::<Result<Vec<_>, _>>()
        .unwrap();

    let tf_variables = _tf_variables
        .iter()
        .filter(|x| !x.name.starts_with("INFRAWEAVE_"))
        .cloned()
        .collect::<Vec<TfVariable>>();
    let tf_extra_environment_variables = _tf_variables
        .iter()
        .filter(|x| x.name.starts_with("INFRAWEAVE_"))
        .map(|x| x.name.clone())
        .collect::<Vec<String>>();
    let tf_outputs = hcl::parse(&tf_content)
        .expect("Failed to parse tf_content")
        .blocks()
        .filter(|b| b.identifier() == "output")
        .map(|block| TfOutput::from_block(block))
        .collect::<Result<Vec<_>, _>>()?;
    let tf_required_providers = get_tf_required_providers_from_tf_files(&tf_content).unwrap();

    if tf_required_providers.is_empty() {
        return Err(ModuleError::NoRequiredProvidersDefined(
            module_yaml.metadata.name.clone(),
        ));
    }

    validate_tf_extra_environment_variables(&tf_extra_environment_variables, &tf_variables)?;

    // Verify that all variable names can survive roundtrip case conversion
    // (snake_case -> camelCase -> snake_case)
    verify_variable_name_roundtrip(&tf_variables).map_err(|e| {
        ModuleError::InvalidVariableNaming(format!("Module '{}': {}", module_yaml.metadata.name, e))
    })?;

    // Verify that all output names can survive roundtrip case conversion
    // (snake_case -> camelCase -> snake_case)
    verify_output_name_roundtrip(&tf_outputs).map_err(|e| {
        ModuleError::InvalidOutputNaming(format!("Module '{}': {}", module_yaml.metadata.name, e))
    })?;

    let mut example_errors: Vec<(String, anyhow::Error)> = Vec::new();

    if let Some(ref mut examples) = module_yaml.spec.examples {
        for example in examples.iter() {
            let example_variables = &example.variables;
            if let Err(example_error) = is_all_module_example_variables_valid(
                &tf_variables,
                &tf_provider_variables,
                example_variables,
                &example.name,
                Casings::SnakeCase,
            ) {
                example_errors.push((example.name.clone(), example_error));
            }
        }

        examples.iter_mut().for_each(|example| {
            example.variables = convert_module_example_variables_to_camel_case(&example.variables);
        });
    }

    if !example_errors.is_empty() {
        let combined_errors = example_errors
            .iter()
            .map(|(name, err)| format!("{}: {}", name, err))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(ModuleError::InvalidExampleVariable(combined_errors));
    }

    let tf_lock_providers: Vec<TfLockProvider> =
        get_providers_from_lockfile(&get_terraform_lockfile(&zip_file).unwrap()).unwrap();

    let infraweave_version =
        std::env::var("VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());

    let module = ModuleResp {
        track: "".to_string(),
        track_version: "".to_string(),
        version: "".to_string(),
        timestamp: get_timestamp(),
        module: module_yaml.metadata.name.clone(),
        module_name: module_yaml.spec.module_name.clone(),
        module_type: "module".to_string(),
        description: module_yaml.spec.description.clone(),
        reference: module_yaml.spec.reference.clone(),
        manifest: module_yaml.clone(),
        module_path: Some(module_format),
        tf_variables,
        tf_outputs,
        tf_providers,
        tf_required_providers,
        tf_lock_providers,
        tf_extra_environment_variables,
        s3_key: format!(
            "{}/{}-{}-IW{}.zip",
            &module_yaml.metadata.name, &module_yaml.metadata.name, identifier, infraweave_version
        ),
        oci_artifact_set: None,
        stack_data: None,
        version_diff: None,
        cpu: module_yaml.spec.cpu.unwrap_or_else(get_default_cpu),
        memory: module_yaml.spec.memory.unwrap_or_else(get_default_memory),
        deprecated: false,
        deprecated_message: None,
        ..Default::default()
    };
    Ok((module, zip_file))
}

pub async fn write_module_to_path(
    module_dir: &Path,
    root_dir: &Path,
    handler: &GenericCloudHandler,
    module_yaml: ModuleManifest,
    source_block: &String,
) -> std::result::Result<(), ModuleError> {
    // get providers metadata
    let tf_providers: Vec<ProviderResp> = get_providers_for_module(handler, &module_yaml).await?;
    if tf_providers.is_empty() {
        // TODO: May exist valid reasons to have provider-less modules, such as naming-convention modules. But not valid now.
        return Err(ModuleError::NoProvidersDefined(
            module_yaml.metadata.name.clone(),
        ));
    }

    validate_providers(&tf_providers);

    let mut tf_provider_mgmt = TfProviderMgmt::new();

    for provider in tf_providers.clone() {
        let provider_zip: Vec<u8> = if http_client::is_http_mode_enabled() {
            http_client::http_download_provider(&provider.s3_key)
                .await
                .expect(&format!(
                    "Failed to download provider {} via HTTP",
                    provider.name
                ))
        } else {
            download_to_vec_from_modules(handler, &provider.s3_key).await
        };

        let tf_content_provider = read_tf_from_zip(&provider_zip).unwrap();

        hcl::parse(&tf_content_provider)
            .expect(&format!(
                "Unable to read terraform from provider {}",
                provider.name
            ))
            .blocks()
            .for_each(|new_block| tf_provider_mgmt.add_block(new_block));
    }

    let module_tf_content = env_utils::read_tf_directory(&root_dir).unwrap();

    let mut module_inputs: Vec<Block> = Vec::new();
    hcl::parse(&module_tf_content)
        .unwrap()
        .blocks()
        .filter(|b| b.identifier() == "output" || b.identifier() == "variable")
        .for_each(|new_block| {
            if new_block.identifier() == "output" {
                let module_output_reference =
                    hcl::expr::Traversal::builder(Variable::new("module").unwrap())
                        .attr(module_yaml.metadata.name.clone())
                        .attr(new_block.labels().first().unwrap().as_str().to_string())
                        .build();
                let mut remapped_block = hcl::edit::structure::Block::from(new_block.clone());
                remapped_block.body.remove_attribute("depends_on"); //depends on can't be copied to root module, won't have access to internal resources
                let mut attr_value = remapped_block.body.get_attribute_mut("value").unwrap();
                *attr_value.value_mut() = hcl::edit::expr::Expression::from(
                    hcl::edit::expr::Traversal::from(module_output_reference),
                );
                let remapped_block = Block::from(remapped_block);
                tf_provider_mgmt.add_block(&remapped_block);
            } else if new_block.identifier() == "variable" {
                module_inputs.push(new_block.clone());
                tf_provider_mgmt.add_block(new_block)
            } else {
                panic!("Unexpected block {}", new_block.identifier())
            }
        });

    write_root_module(module_dir, &tf_provider_mgmt, &module_inputs);
    write_root_module_call(
        module_dir,
        module_yaml.metadata.name.clone(),
        module_yaml.spec.module_name.clone(),
        module_yaml.spec.version.clone(),
        &module_inputs,
        &providers(&tf_providers),
        source_block,
    )?;

    module_dir
        .to_str()
        .ok_or_else(|| ModuleError::ValidationError("Invalid module directory path".to_string()))?;
    Ok(())
}

fn write_root_module(
    root_dir: &Path,
    tf_provider_mgmt: &TfProviderMgmt,
    module_inputs: &[hcl::Block],
) {
    let data = tf_provider_mgmt.data();
    if !data.is_empty() {
        let tf_root_data =
            hcl::format::to_string(&hcl::Body::builder().add_blocks(data).build()).unwrap();
        info!("Root data:\n{}", &tf_root_data);
        std::fs::write(root_dir.join("data.tf"), tf_root_data)
            .expect("Unable to write root data.tf");
    }

    let mut mapped_locals: Vec<String> = vec![];
    if let Some(mut locals) = tf_provider_mgmt.locals().iter().next().cloned() {
        let outputs = tf_provider_mgmt.output();
        for attr in locals.body.attributes_mut() {
            if let Some(out) = outputs.iter().find(|b| {
                b.identifier() == "output" && b.labels.iter().any(|bl| bl.as_str() == attr.key())
            }) {
                if let Some(val) = out.body().attributes().find(|attr| attr.key() == "value") {
                    attr.expr = val.expr.clone();
                    mapped_locals.push(attr.key().to_string());
                }
            }
        }
        let tf_root_locals =
            hcl::format::to_string(&hcl::Body::builder().add_block(locals.clone()).build())
                .unwrap();
        info!("Root locals:\n{}", &tf_root_locals);
        std::fs::write(root_dir.join("locals.tf"), tf_root_locals)
            .expect("Unable to write root locals.tf");
    }

    let output = tf_provider_mgmt.output();
    if !output.is_empty() {
        let tf_root_output =
            hcl::format::to_string(&hcl::Body::builder().add_blocks(output).build()).unwrap();
        info!("Root outputs:\n{}", &tf_root_output);
        std::fs::write(root_dir.join("outputs.tf"), tf_root_output)
            .expect("Unable to write root outputs.tf");
    }
    let ephemeral = tf_provider_mgmt.ephemeral();
    if !ephemeral.is_empty() {
        let tf_root_ephemeral =
            hcl::format::to_string(&hcl::Body::builder().add_blocks(ephemeral).build()).unwrap();
        info!("Root ephemerals:\n{}", &tf_root_ephemeral);
        std::fs::write(root_dir.join("ephemeral.tf"), tf_root_ephemeral)
            .expect("Unable to write root ephemeral.tf");
    }

    let providers = tf_provider_mgmt.provider_configuration();
    if !providers.is_empty() {
        let tf_root_providers =
            hcl::format::to_string(&hcl::Body::builder().add_blocks(providers).build()).unwrap();
        info!("Root providers:\n{}", &tf_root_providers);
        std::fs::write(root_dir.join("providers.tf"), tf_root_providers)
            .expect("Unable to write root providers.tf");
    }

    let variables = tf_provider_mgmt.variables();
    if !variables.is_empty() {
        let tf_root_variables = hcl::format::to_string(
            &hcl::Body::builder()
                .add_blocks(
                    variables
                        .iter()
                        .filter(|v| {
                            let name = v.labels[0].as_str();
                            module_inputs.iter().any(|b| b.labels() == v.labels())
                                || mapped_locals.contains(&name.to_string()) == false
                        })
                        .cloned()
                        .collect::<Vec<hcl::Block>>(),
                )
                .build(),
        )
        .unwrap();
        info!("Root variables:\n{}", &tf_root_variables);
        std::fs::write(root_dir.join("variables.tf"), tf_root_variables)
            .expect("Unable to write root variables.tf");
    }

    if let Some(terraform) = tf_provider_mgmt.terraform().iter().next().cloned() {
        let tf_root_version =
            hcl::format::to_string(&hcl::Body::builder().add_block(terraform).build()).unwrap();
        info!("Root version:\n{}", &tf_root_version);
        std::fs::write(root_dir.join("version.tf"), tf_root_version)
            .expect("Unable to write root version.tf");
    }
}

fn write_root_module_call(
    root_dir: &Path,
    name: String,
    kind: String,
    version: Option<String>,
    module_inputs: &[hcl::Block],
    providers: &Vec<(hcl::ObjectKey, hcl::Expression)>,
    source_block: &String,
) -> Result<()> {
    let deployment = DeploymentManifest {
        api_version: "infraweave.io/v1".to_string(),
        metadata: DeploymentMetadata {
            name,
            namespace: None,
            annotations: None,
            labels: None,
        },
        kind,
        spec: DeploymentSpec {
            module_version: version,
            stack_version: None,
            region: "N/A".to_string(),
            reference: None,
            variables: serde_yaml::Mapping::with_capacity(0),
            dependencies: None,
            drift_detection: None,
        },
    };

    let module_call_builder = Body::builder()
        .add_block(module_block(
            &deployment,
            &variables(
                &module_inputs
                    .iter()
                    .map(|block| match TfVariable::try_from(block) {
                        Ok(tf_var) => Ok((
                            tf_var.name.clone(),
                            Some(tf_var.name.clone()),
                            tf_var.required(),
                        )),
                        Err(e) => Err(e),
                    })
                    .collect::<Result<_, _>>()?,
                &deployment,
                &TfInputResolver::new(Vec::new(), Vec::new()),
            )?,
            providers,
            &Vec::with_capacity(0),
            None,
            source_block,
        ))
        .build();

    let tf_root_main = hcl::format::to_string(&module_call_builder).unwrap();

    info!("Root module call:\n{}", &tf_root_main);
    std::fs::write(root_dir.join("main.tf"), tf_root_main)
        .expect("Unable to write root providers.tf");
    Ok(())
}

fn validate_providers(tf_providers: &Vec<ProviderResp>) {
    let mut provider_map: HashMap<String, Vec<&ProviderResp>> = HashMap::new();
    tf_providers.iter().for_each(|p| {
        let key = p.manifest.spec.configuration_name();
        if !provider_map.contains_key(&key) {
            provider_map.insert(key, Vec::new());
        }
        let provider_vec = provider_map
            .get_mut(&p.manifest.spec.configuration_name())
            .unwrap();
        provider_vec.push(p);
    });

    for (configuation_name, provider_vec) in provider_map.iter() {
        if provider_vec.len() > 1 {
            panic!(
                "configuration name \"{}\" occurs in multiple providers [{}], this is not allowed, update providers in module.yaml", 
                configuation_name,
                provider_vec.iter().map(|p|p.name.clone()).collect::<Vec<_>>().join(", "),
            );
        }
    }
}

pub async fn publish_module(
    handler: &GenericCloudHandler,
    version_arg: Option<&str>,
    track: &str,
    mut module: ModuleResp,
    module_zip: Vec<u8>,
) -> Result<(), ModuleError> {
    if let Some(version) = version_arg {
        if module.manifest.spec.version.is_some() {
            panic!("Version both as argument and in manifest is not supported!")
        }
        info!("Using version: {version}");
        module.version = version.to_string();
    } else if let Some(version) = &module.manifest.spec.version {
        module.version = version.to_string();
    } else {
        panic!("No version provided as argument or in manifest!");
    }
    ensure_track_matches_version(track, &module.version)?;

    module.track = track.to_string();
    module.track_version = format!(
        "{}#{}",
        track,
        zero_pad_semver(module.version.as_str(), 3).map_err(|e| anyhow::anyhow!(e))?
    );

    let version = semver_parse(&module.version).map_err(|e| anyhow::anyhow!(e))?;

    info!(
        "Publishing module: {}, version \"{}.{}.{}\", pre-release/track \"{}\", build \"{}\"",
        module.module, version.major, version.minor, version.patch, version.pre, version.build
    );

    // In HTTP mode the server validates on its side, so skip client-side validation reads.
    if !http_client::is_http_mode_enabled() {
        let _latest_version: Option<ModuleResp> = match compare_latest_version(
            handler,
            &module.module,
            &module.version,
            track,
            ModuleType::Module,
        )
        .await
        {
            Ok(existing_version) => existing_version, // Returns existing module if newer, otherwise it's the first module version to be published
            Err(error) => {
                // If the module version already exists and is older, exit
                return Err(ModuleError::ModuleVersionExists(
                    module.version.clone(),
                    error.to_string(),
                ));
            }
        };

        if let Ok(Some(_existing_stack)) =
            handler.get_latest_stack_version(&module.module, "").await
        {
            return Err(ModuleError::ValidationError(format!(
                "A stack with the name '{}' already exists. Modules and stacks cannot share the same name.",
                module.module
            )));
        }
    }

    // Version diff feature has been deprecated - always set to None for backward compatibility
    module.version_diff = None;

    let zip_base64 = base64.encode(&module_zip);

    // HTTP API mode: send built module to server for upload/storage only
    if http_client::is_http_mode_enabled() {
        info!("HTTP mode: Sending built module to API for upload and storage");

        let module_json = serde_json::to_value(&module)
            .map_err(|e| ModuleError::PublishError(format!("Failed to serialize module: {}", e)))?;
        let job_id = uuid::Uuid::new_v4().to_string();

        http_client::http_publish_module(
            &zip_base64,
            &module_json,
            track,
            &module.version,
            &job_id,
        )
        .await
        .map_err(|e| ModuleError::PublishError(format!("Failed to upload module: {}", e)))?;

        info!("Module uploaded successfully via HTTP API");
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
        "Publishing module and ensuring providers in all regions with concurrency limit: {}",
        effective_concurrency_limit
    );

    // Combine all upload tasks into a single vector using boxed futures
    let mut all_upload_tasks: Vec<
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ModuleError>> + Send>>,
    > = Vec::new();

    // Add provider upload tasks
    for region in all_regions.iter() {
        for provider in module.tf_lock_providers.iter() {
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

    // Add module upload tasks
    for region in all_regions.iter() {
        let handler = handler.clone();
        let region = region.clone();
        let module_ref = module.clone();
        let zip_base64_ref = zip_base64.clone();

        let task = Box::pin(async move {
            let region_handler = handler.copy_with_region(&region).await;
            match upload_module(&region_handler, &module_ref, &zip_base64_ref, true).await {
                Ok(_) => {
                    println!(
                        "Module {} is cached in region {}",
                        module_ref.module, region
                    );
                    Ok(())
                }
                Err(error) => Err(ModuleError::UploadModuleError(format!(
                    "Failed to upload module {} to region {}: {}",
                    module_ref.module, region, error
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

    info!("Successfully completed all provider and module uploads");
    Ok(())
}

pub async fn publish_module_from_zip(
    _handler: &GenericCloudHandler,
    mut _module_yaml: ModuleManifest,
    _track: &str,
    _zip_file: &[u8],
    _oci_artifact_set: Option<OciArtifactSet>,
    _module_variables: Option<Vec<TfVariable>>,
) -> Result<(), ModuleError> {
    Err(ModuleError::Other(anyhow::Error::msg(
        "No longer supported, will be re-worked!",
    )))
}

pub async fn get_providers_for_module(
    handler: &GenericCloudHandler,
    module: &ModuleManifest,
) -> Result<Vec<ProviderResp>, anyhow::Error> {
    let mut providers: Vec<ProviderResp> = vec![];
    for provider in module.spec.providers.iter() {
        match handler.get_latest_provider_version(&provider.name).await {
            Ok(provider_result) => match provider_result {
                Some(provider) => providers.push(provider),
                None => {
                    return Err(anyhow::anyhow!(
                        "No provider found with name: {}",
                        provider.name
                    ));
                }
            },
            Err(error) => {
                panic!(
                    "Failed to get latest provider {} version: {}",
                    provider.name, error
                );
            }
        }
    }
    Ok(providers)
}

pub async fn upload_module(
    handler: &GenericCloudHandler,
    module: &ModuleResp,
    zip_base64: &String,
    make_latest: bool,
) -> anyhow::Result<(), anyhow::Error> {
    match handler
        .upload_file_base64(&module.s3_key, "modules", zip_base64)
        .await
    {
        Ok(_) => {
            info!("Successfully uploaded module zip file to storage");
        }
        Err(error) => {
            return Err(anyhow::anyhow!("Failed to upload to S3: {}", error));
        }
    }

    match insert_module(handler, module, make_latest).await {
        Ok(_) => {
            info!(
                "Successfully published module {} metadata in region",
                module.module
            );
        }
        Err(error) => {
            return Err(anyhow::anyhow!("{}", error));
        }
    }

    info!(
        "Publishing version {} of module {}",
        module.version, module.module
    );

    Ok(())
}

/// Server-side publish: validates version ordering and name uniqueness, then uploads to all regions.
/// Called by the internal-api when receiving a module publish request over HTTP.
pub async fn server_publish_module(
    handler: &GenericCloudHandler,
    module: &ModuleResp,
    zip_base64: &str,
    all_regions: &[String],
) -> Result<(), ModuleError> {
    if all_regions.is_empty() {
        return Err(ModuleError::ValidationError(
            "At least one region is required to publish module".to_string(),
        ));
    }

    // Validate version ordering
    compare_latest_version(
        handler,
        &module.module,
        &module.version,
        &module.track,
        ModuleType::Module,
    )
    .await
    .map_err(|e| ModuleError::ModuleVersionExists(module.version.clone(), e.to_string()))?;

    // Ensure no stack exists with the same name
    if let Ok(Some(_)) = handler.get_latest_stack_version(&module.module, "").await {
        return Err(ModuleError::ValidationError(format!(
            "A stack with the name '{}' already exists. Modules and stacks cannot share the same name.",
            module.module
        )));
    }

    for region in all_regions.iter() {
        let region_handler = handler.copy_with_region(region).await;
        upload_module(&region_handler, module, &zip_base64.to_string(), true)
            .await
            .map_err(|e| {
                ModuleError::UploadModuleError(format!(
                    "Failed to upload module to region {}: {}",
                    region, e
                ))
            })?;
        info!("Module uploaded to region {}", region);
    }

    info!(
        "Module {} version {} uploaded successfully to all regions",
        module.module, module.version
    );
    Ok(())
}

pub async fn insert_module(
    handler: &GenericCloudHandler,
    module: &ModuleResp,
    make_latest: bool,
) -> anyhow::Result<String> {
    let module_table_placeholder = "modules";

    let mut transaction_items = vec![];

    let id: String = format!(
        "MODULE#{}",
        get_module_identifier(&module.module, &module.track)
    );

    // -------------------------
    // Module metadata
    // -------------------------
    let mut module_payload = serde_json::to_value(serde_json::json!({
        "PK": id.clone(),
        "SK": format!("VERSION#{}", zero_pad_semver(&module.version, 3)?),
    }))
    .unwrap();

    let module_value = serde_json::to_value(module)?;
    merge_json_dicts(&mut module_payload, &module_value);

    transaction_items.push(serde_json::json!({
        "Put": {
            "TableName": module_table_placeholder,
            "Item": module_payload
        }
    }));

    if make_latest {
        // -------------------------
        // Latest module version
        // -------------------------
        // It is inserted as a MODULE (above) but LATEST-prefix is used to differentiate stack and module (to reduce maintenance)
        let latest_pk = if module.stack_data.is_some() {
            "LATEST_STACK"
        } else {
            "LATEST_MODULE"
        };
        let mut latest_module_payload = serde_json::to_value(serde_json::json!({
            "PK": latest_pk,
            "SK": id.clone(),
        }))?;

        // Use the same module metadata to the latest module version
        merge_json_dicts(&mut latest_module_payload, &module_value);

        transaction_items.push(serde_json::json!({
            "Put": {
                "TableName": module_table_placeholder,
                "Item": latest_module_payload
            }
        }));
    }

    let transaction_items_value = serde_json::json!(transaction_items);
    handler.transact_write(&transaction_items_value).await?;
    Ok("{}".to_string())
}

pub async fn deprecate_module(
    handler: &GenericCloudHandler,
    module: &str,
    track: &str,
    version: &str,
    message: Option<&str>,
    all_regions: &[String],
) -> anyhow::Result<()> {
    if all_regions.is_empty() {
        return Err(anyhow!(
            "At least one region is required to deprecate module"
        ));
    }

    info!(
        "Deprecating module: {}, track: {}, version: {}",
        module, track, version
    );

    // First, fetch the existing module version to ensure it exists and get all its data
    let existing_module = match handler.get_module_version(module, track, version).await? {
        Some(module) => module,
        None => {
            return Err(anyhow!(
                "Module {} version {} not found in track {}",
                module,
                version,
                track
            ));
        }
    };

    // Check if this version is already deprecated
    if existing_module.deprecated {
        return Err(anyhow!(
            "Module {} version {} is already deprecated",
            module,
            version
        ));
    }

    // Check if this is the latest version - we don't allow deprecating the latest version
    let latest_module = if existing_module.stack_data.is_some() {
        handler.get_latest_stack_version(module, track).await?
    } else {
        handler.get_latest_module_version(module, track).await?
    };

    if let Some(latest) = latest_module {
        if latest.version == version {
            return Err(anyhow!(
                "Cannot deprecate the latest version ({}) of module {} in track {}.\n\
                Please publish a new version that resolves the issue before deprecating this version.",
                version,
                module,
                track
            ));
        }
    }

    let module_table_placeholder = "modules";
    let mut transaction_items = vec![];

    let id: String = format!("MODULE#{}", get_module_identifier(module, track));

    // Update the specific version record
    let mut module_payload = serde_json::to_value(serde_json::json!({
        "PK": id.clone(),
        "SK": format!("VERSION#{}", zero_pad_semver(version, 3)?),
    }))
    .unwrap();

    // Serialize the existing module with deprecated flag set to true and optional message
    let mut updated_module = existing_module.clone();
    updated_module.deprecated = true;
    updated_module.deprecated_message = message.map(|s| s.to_string());
    let module_value = serde_json::to_value(&updated_module)?;
    merge_json_dicts(&mut module_payload, &module_value);

    transaction_items.push(serde_json::json!({
        "Put": {
            "TableName": module_table_placeholder,
            "Item": module_payload
        }
    }));

    let items = serde_json::to_value(&transaction_items)?;
    let payload = env_defs::transact_write_event(&items);

    info!("Deprecating module in all regions...");

    // Update module in all regions
    for region in all_regions.iter() {
        let region_handler = handler.copy_with_region(region).await;

        match region_handler.run_function(&payload).await {
            Ok(_) => {
                info!(
                    "Successfully deprecated module {} version {} in track {} in region {}",
                    module, version, track, region
                );
            }
            Err(e) => {
                return Err(anyhow!(
                    "Failed to deprecate module in region {}: {}",
                    region,
                    e
                ));
            }
        }
    }

    info!(
        "Successfully deprecated module {} version {} in track {} in all regions",
        module, version, track
    );

    Ok(())
}

pub async fn promote_module(
    handler: &GenericCloudHandler,
    module: &str,
    from_version: &str,
    from_track: &str,
    to_version: &str,
    to_track: &str,
    comment: Option<&str>,
) -> anyhow::Result<()> {
    ensure_track_matches_version(to_track, to_version)?;
    match handler
        .get_module_version(module, from_track, &from_version)
        .await
    {
        Ok(Some(from_module_resp)) => {
            if from_module_resp.deprecated {
                return Err(anyhow!(format!(
                    "source module {}@{} in track: {} is deprecated!",
                    module, from_version, from_track
                )));
            }
            match handler
                .get_module_version(module, to_track, to_version)
                .await
            {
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
                    // Version diff feature has been deprecated - always set to None for backward compatibility
                    to_module_resp.version_diff = None;
                    match insert_module_all_regions(handler, to_module_resp, latest).await {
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
                        module,
                        to_version,
                        to_track
                    ));
                }
                Err(e) => {
                    return Err(anyhow!(
                        "unable to query for {}@{} in track: {}: {}",
                        module,
                        to_version,
                        to_track,
                        e,
                    ))
                }
            }
        }
        Ok(None) => {
            return Err(anyhow!(
                "can't find module to promote: {}@{} in track: {}",
                module,
                from_version,
                from_track
            ));
        }
        Err(e) => {
            return Err(anyhow!(
                "unable to query for {}@{} in track: {}: {}",
                module,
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
        .get_latest_module_version(&module_resp.module, &module_resp.track)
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
            "module {}@{} already exists with an equal or higher version({}) in track {}",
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
                "module {} already exists with a higher version({}, same major) in track {}",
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
    match get_all_module_versions_all(handler, &module_resp.module, &module_resp.track).await {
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

pub(super) async fn get_all_module_versions_all(
    handler: &GenericCloudHandler,
    module: &str,
    track: &str,
) -> anyhow::Result<Vec<ModuleResp>> {
    handler.get_all_module_versions(module, track).await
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

async fn insert_module_all_regions(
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

    info!("Successfully promoted in all regions");
    Ok(())
}

pub async fn compare_latest_version(
    handler: &GenericCloudHandler,
    module: &str,
    version: &str,
    track: &str,
    module_type: ModuleType,
) -> Result<Option<ModuleResp>, anyhow::Error> {
    if version.starts_with("0.0.0") {
        warn!("Skipping version check for unreleased version {}", version);
        return Ok(None); // Used for unreleased versions (for testing in pipeline)
    }

    let fetch_module: Result<Option<ModuleResp>, anyhow::Error> = match module_type {
        ModuleType::Module => handler.get_latest_module_version(module, track).await,
        ModuleType::Stack => handler.get_latest_stack_version(module, track).await,
    };

    let entity = if module_type == ModuleType::Module {
        "Module"
    } else {
        "Stack"
    };

    match fetch_module {
        Ok(fetch_module) => {
            if let Some(latest_module) = fetch_module {
                let manifest_version = env_utils::semver_parse(version)?;
                let latest_version = env_utils::semver_parse(&latest_module.version)?;

                // Since semver crate breaks the semver spec (to follow cargo-variant) by also comparing build numbers, we need to compare without build
                // https://github.com/dtolnay/semver/issues/172
                let manifest_version_no_build = env_utils::semver_parse_without_build(version)?;
                let latest_version_no_build =
                    env_utils::semver_parse_without_build(&latest_module.version)?;

                debug!("manifest_version: {:?}", manifest_version);
                debug!("latest_version: {:?}", latest_version);

                match manifest_version_no_build.cmp(&latest_version_no_build) {
                    Ordering::Equal => {
                        // Same version number, check build
                        if manifest_version.build == latest_version.build {
                            Err(anyhow::anyhow!(
                                "{} version {} already exists in track {}",
                                entity,
                                manifest_version,
                                track
                            ))
                        } else {
                            info!(
                                "Newer build version of same version {} => {}",
                                latest_version.build, manifest_version.build
                            );
                            Ok(Some(latest_module))
                        }
                    }

                    Ordering::Less => Err(anyhow::anyhow!(
                        "{} version {} is older than the latest version {} in track {}",
                        entity,
                        manifest_version,
                        latest_version,
                        track
                    )),

                    Ordering::Greater => {
                        info!(
                            "{} version {} is confirmed to be the newest version",
                            entity, manifest_version
                        );
                        Ok(Some(latest_module))
                    }
                }
            } else {
                info!(
                    "No existing {} version found in track {}, this is the first version",
                    entity, track
                );
                Ok(None)
            }
        }
        Err(e) => Err(anyhow::anyhow!("An error occurred: {:?}", e)),
    }
}

pub async fn download_to_vec_from_modules(
    handler: &GenericCloudHandler,
    s3_key: &String,
) -> Vec<u8> {
    info!("Downloading module from {}...", s3_key);

    // In HTTP mode, we can't download old versions (no presigned URL support yet)
    // This function should not be called in HTTP mode - version comparison is skipped
    if http_client::is_http_mode_enabled() {
        panic!("download_to_vec_from_modules called in HTTP mode - this should not happen! Version comparison should be skipped.");
    }

    let url = match get_modules_download_url(handler, s3_key).await {
        Ok(url) => url,
        Err(e) => {
            panic!("Error: {:?}", e);
        }
    };

    match env_utils::download_zip_to_vec(&url).await {
        Ok(content) => {
            info!("Downloaded module");
            content
        }
        Err(e) => {
            panic!("Error: {:?}", e);
        }
    }
}

pub async fn get_modules_download_url(
    handler: &GenericCloudHandler,
    key: &str,
) -> Result<String, anyhow::Error> {
    let url = match handler.generate_presigned_url(key, "modules").await {
        Ok(response) => response,
        Err(e) => {
            return Err(anyhow::anyhow!("Failed to read db: {}", e));
        }
    };
    Ok(url)
}

fn is_all_module_example_variables_valid(
    tf_variables: &[TfVariable],
    provider_variables: &[TfVariable],
    example_variables: &serde_yaml::Value,
    example_name: &str,
    casing_type: Casings,
) -> Result<(), anyhow::Error> {
    match serde_json::to_value(example_variables) {
        Ok(example_variables_json) => {
            verify_variable_existence_and_type(
                &tf_variables,
                &provider_variables,
                &example_variables_json,
            )?;
            verify_required_variables_are_set(
                &tf_variables,
                &provider_variables,
                &example_variables_json,
            )?;
            verify_variable_claim_casing(&example_name, &example_variables_json, casing_type)?;
            Ok(())
        }
        Err(e) => Err(anyhow::anyhow!(
            "Failed to parse example variables to JSON: {}",
            e
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use env_defs::{ProviderManifest, ProviderMetaData, ProviderSpec};

    #[cfg(test)]
    mod write_root_module {
        use super::super::write_root_module;
        use crate::logic::tf_provider_mgmt::TfProviderMgmt;
        use env_utils::read_tf_directory;
        use pretty_assertions::assert_eq;

        #[test]
        fn write_root_no_mapping() {
            let module_inputs: Vec<hcl::Block> = vec![hcl::Block::builder("variable")
                .add_label("other_variable")
                .add_attribute(hcl::Attribute::new(
                    "type",
                    hcl::to_expression("string").unwrap(),
                ))
                .build()];

            assert_eq!(
                execute_write_root_module(
                    r#"
                    output "first_output" {
                        value = module.a.field
                    }

                    locals {
                        some_variable = var.some_variable
                        other_variable = var.other_variable
                    }

                    variable "some_variable" {
                        type = string
                    }

                    variable "other_variable" {
                        type = string
                    }
                    "#,
                    &module_inputs
                ),
                hcl::parse(
                    r#"
                    locals {
                        some_variable = var.some_variable
                        other_variable = var.other_variable
                    }

                    output "first_output" {
                        value = module.a.field
                    }

                    variable "some_variable" {
                        type = string
                    }

                    variable "other_variable" {
                        type = string
                    }
                    "#
                )
                .unwrap()
            );
        }

        #[test]
        fn write_root_map_and_remove_variable() {
            let module_inputs: Vec<hcl::Block> = vec![hcl::Block::builder("variable")
                .add_label("other_variable")
                .add_attribute(hcl::Attribute::new(
                    "type",
                    hcl::to_expression("string").unwrap(),
                ))
                .build()];

            assert_eq!(
                execute_write_root_module(
                    r#"
                    locals {
                        some_variable = var.some_variable
                        other_variable = var.other_variable
                    }

                    output "some_variable" {
                        value = module.a.field
                    }

                    variable "some_variable" {
                        type = string
                    }

                    variable "other_variable" {
                        type = string
                    }
                    "#,
                    &module_inputs
                ),
                hcl::parse(
                    r#"
                    locals {
                        some_variable = module.a.field
                        other_variable = var.other_variable
                    }

                    output "some_variable" {
                        value = module.a.field
                    }

                    variable "other_variable" {
                        type = string
                    }
                    "#
                )
                .unwrap()
            );
        }

        #[test]
        fn write_root_map_and_retain_variable_its_used_by_module() {
            let module_inputs: Vec<hcl::Block> = vec![hcl::Block::builder("variable")
                .add_label("other_variable")
                .add_attribute(hcl::Attribute::new(
                    "type",
                    hcl::to_expression("string").unwrap(),
                ))
                .build()];

            assert_eq!(
                execute_write_root_module(
                    r#"
                    locals {
                        some_variable = var.some_variable
                        other_variable = var.other_variable
                    }
                    
                    output "some_variable" {
                        value = module.a.field
                    }

                    output "other_variable" {
                        value = module.b.field
                    }

                    variable "some_variable" {
                        type = string
                    }

                    variable "other_variable" {
                        type = string
                    }
                    "#,
                    &module_inputs
                ),
                hcl::parse(
                    r#"
                    locals {
                        some_variable = module.a.field
                        other_variable = module.b.field
                    }

                    output "some_variable" {
                        value = module.a.field
                    }

                    output "other_variable" {
                        value = module.b.field
                    }

                    variable "other_variable" {
                        type = string
                    }
                    "#
                )
                .unwrap()
            );
        }

        fn execute_write_root_module(
            tf_content_in: &str,
            module_inputs: &[hcl::Block],
        ) -> hcl::Body {
            let mut tf_provider_mgmt = TfProviderMgmt::new();
            hcl::parse(tf_content_in)
                .unwrap()
                .blocks()
                .for_each(|new_block| tf_provider_mgmt.add_block(new_block));
            let temp_dir = env_utils::tempdir().unwrap();
            let root_dir = temp_dir.path();
            write_root_module(root_dir, &tf_provider_mgmt, module_inputs);
            hcl::parse(&read_tf_directory(root_dir).unwrap()).unwrap()
        }
    }

    #[cfg(test)]
    mod write_root_module_call {
        use env_utils::read_tf_directory;
        use pretty_assertions::assert_eq;

        use crate::logic::api_module::write_root_module_call;

        #[test]
        fn validate_source() {
            assert_eq!(
                execute_write_root_module_call(
                    "a".to_string(),
                    "SomeKind".to_string(),
                    Some("1.0.2-dev+abc123".to_string()),
                    &Vec::with_capacity(0),
                    &Vec::with_capacity(0),
                ),
                hcl::parse(
                    r#"
                    module "a" {
                        source = "./SomeKind-1.0.2-dev+abc123"
                    }
                    "#
                )
                .unwrap()
            )
        }

        #[test]
        fn multiple_providers_and_alias() {
            assert_eq!(
                execute_write_root_module_call(
                    "a".to_string(),
                    "SomeKind".to_string(),
                    Some("1.0.2-dev+abc123".to_string()),
                    &Vec::with_capacity(0),
                    &vec![
                        (
                            hcl::ObjectKey::Identifier(hcl::Identifier::sanitized(
                                "aws".to_string()
                            )),
                            to_expression("aws")
                        ),
                        (
                            hcl::ObjectKey::Expression(to_expression("aws.other")),
                            to_expression("aws.other")
                        ),
                        (
                            hcl::ObjectKey::Identifier(hcl::Identifier::sanitized(
                                "helm".to_string()
                            )),
                            to_expression("helm")
                        ),
                    ],
                ),
                hcl::parse(
                    r#"
                    module "a" {
                        source = "./SomeKind-1.0.2-dev+abc123"
                        providers = {
                            aws = aws
                            aws.other = aws.other
                            helm = helm
                        }
                    }
                    "#
                )
                .unwrap()
            )
        }

        #[test]
        fn map_variables() {
            assert_eq!(
                execute_write_root_module_call(
                    "a".to_string(),
                    "SomeKind".to_string(),
                    Some("1.0.2-dev+abc123".to_string()),
                    &vec![
                        hcl::Block::builder("variable")
                            .add_label("var1")
                            .add_attribute(hcl::Attribute::new("type", to_expression("string")))
                            .build(),
                        hcl::Block::builder("variable")
                            .add_label("var2")
                            .add_attribute(hcl::Attribute::new("type", to_expression("string")))
                            .build(),
                    ],
                    &Vec::with_capacity(0),
                ),
                hcl::parse(
                    r#"
                    module "a" {
                        source = "./SomeKind-1.0.2-dev+abc123"
                        var1 = var.var1
                        var2 = var.var2
                    }
                    "#
                )
                .unwrap()
            )
        }

        #[test]
        fn source_provider_variable() {
            assert_eq!(
                execute_write_root_module_call(
                    "a".to_string(),
                    "SomeKind".to_string(),
                    Some("1.0.2-dev+abc123".to_string()),
                    &vec![
                        hcl::Block::builder("variable")
                            .add_label("var1")
                            .add_attribute(hcl::Attribute::new("type", to_expression("string")))
                            .build(),
                        hcl::Block::builder("variable")
                            .add_label("var2")
                            .add_attribute(hcl::Attribute::new("type", to_expression("string")))
                            .build(),
                    ],
                    &vec![
                        (
                            hcl::ObjectKey::Identifier(hcl::Identifier::sanitized(
                                "aws".to_string()
                            )),
                            to_expression("aws")
                        ),
                        (
                            hcl::ObjectKey::Expression(to_expression("aws.other")),
                            to_expression("aws.other")
                        ),
                        (
                            hcl::ObjectKey::Identifier(hcl::Identifier::sanitized(
                                "helm".to_string()
                            )),
                            to_expression("helm")
                        ),
                    ],
                ),
                hcl::parse(
                    r#"
                    module "a" {
                        source = "./SomeKind-1.0.2-dev+abc123"
                        var1 = var.var1
                        var2 = var.var2
                        providers = {
                            aws = aws
                            aws.other = aws.other
                            helm = helm
                        }
                    }
                    "#
                )
                .unwrap()
            )
        }

        //TODO: replace when we bump HCL version
        fn to_expression(input: &str) -> hcl::Expression {
            let expr: hcl::edit::expr::Expression = hcl::edit::parser::parse_expr(input).unwrap();
            expr.into()
        }

        fn execute_write_root_module_call(
            name: String,
            kind: String,
            version: Option<String>,
            module_inputs: &[hcl::Block],
            providers: &Vec<(hcl::ObjectKey, hcl::Expression)>,
        ) -> hcl::Body {
            let temp_dir = env_utils::tempdir().unwrap();
            let root_dir = temp_dir.path();
            write_root_module_call(
                root_dir,
                name,
                kind,
                version,
                module_inputs,
                providers,
                &"./SomeKind-1.0.2-dev+abc123".to_string(),
            )
            .expect("Unable to write root module");
            hcl::parse(&read_tf_directory(root_dir).unwrap()).unwrap()
        }
    }

    #[test]
    fn test_is_example_variables_valid() {
        let tf_variables = vec![
            TfVariable {
                name: "bucket_name".to_string(),
                description: "The name of the bucket".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            },
            TfVariable {
                name: "tags".to_string(),
                description: "The tags to apply to the bucket".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("map".to_string()),
            },
            TfVariable {
                name: "port_mapping".to_string(),
                description: "The port mapping".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("list".to_string()),
            },
        ];
        let example_variables = serde_yaml::from_str::<serde_yaml::Value>(
            r#"
bucket_name: some-bucket-name
tags:
  oneTag: value1
  anotherTag: value2
port_mapping:
  - containerPort: 80
    hostPort: 80
"#,
        )
        .unwrap();
        let result = is_all_module_example_variables_valid(
            &tf_variables,
            &[],
            &example_variables,
            "test_example",
            Casings::SnakeCase,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_is_example_variables_valid_true_has_default() {
        let tf_variables = vec![
            TfVariable {
                name: "instance_name".to_string(),
                description: "Instance name".to_string(),
                default: Some(serde_json::Value::String("my-instance".to_string())),
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            },
            TfVariable {
                name: "bucket_name".to_string(),
                description: "Bucket name".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            },
        ];
        let example_variables = serde_yaml::from_str::<serde_yaml::Value>(
            r#"
bucket_name: some-bucket-name
"#,
        )
        .unwrap();
        let result = is_all_module_example_variables_valid(
            &tf_variables,
            &[],
            &example_variables,
            "test_example",
            Casings::SnakeCase,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_is_example_variables_valid_false_has_no_default() {
        let tf_variables = vec![
            TfVariable {
                name: "instance_name".to_string(),
                description: "Instance name".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            },
            TfVariable {
                name: "bucket_name".to_string(),
                description: "Bucket name".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            },
        ];
        let example_variables = serde_yaml::from_str::<serde_yaml::Value>(
            r#"
bucket_name: some-bucket-name
"#,
        )
        .unwrap();
        let result = is_all_module_example_variables_valid(
            &tf_variables,
            &[],
            &example_variables,
            "test_example",
            Casings::SnakeCase,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_is_example_variables_valid_false_has_no_default_but_nullable() {
        let tf_variables = vec![
            TfVariable {
                name: "instance_name".to_string(),
                description: "Instance name".to_string(),
                default: None,
                sensitive: false,
                nullable: true,
                _type: serde_json::Value::String("string".to_string()),
            },
            TfVariable {
                name: "bucket_name".to_string(),
                description: "Bucket name".to_string(),
                default: None,
                sensitive: false,
                nullable: false,
                _type: serde_json::Value::String("string".to_string()),
            },
        ];
        let example_variables = serde_yaml::from_str::<serde_yaml::Value>(
            r#"
bucket_name: some-bucket-name
"#,
        )
        .unwrap();
        let result = is_all_module_example_variables_valid(
            &tf_variables,
            &[],
            &example_variables,
            "test_example",
            Casings::SnakeCase,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_is_example_variables_valid_false_required_missing() {
        let tf_variables = vec![TfVariable {
            name: "bucket_name".to_string(),
            description: "The name of the bucket".to_string(),
            default: None,
            sensitive: false,
            nullable: false,
            _type: serde_json::Value::String("string".to_string()),
        }];
        let example_variables = serde_yaml::from_str::<serde_yaml::Value>(
            r#"
tags:
  oneTag: value1
  anotherTag: value2
port_mapping:
  - containerPort: 80
    hostPort: 80
"#,
        )
        .unwrap();
        let result = is_all_module_example_variables_valid(
            &tf_variables,
            &[],
            &example_variables,
            "test_example",
            Casings::SnakeCase,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_is_example_variables_snake_case_false() {
        let tf_variables = vec![TfVariable {
            name: "bucketName".to_string(),
            description: "Bucket name".to_string(),
            default: None,
            sensitive: false,
            nullable: false,
            _type: serde_json::Value::String("string".to_string()),
        }];
        let example_variables = serde_yaml::from_str::<serde_yaml::Value>(
            r#"
bucketName: some-bucket-name
"#,
        )
        .unwrap();
        let result = is_all_module_example_variables_valid(
            &tf_variables,
            &[],
            &example_variables,
            "test_example",
            Casings::SnakeCase,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_providers_all_ok() {
        let tf_providers = vec![
            ProviderResp {
                name: "helm".to_string(),
                version: "1.0.0".to_string(),
                timestamp: "".to_string(),
                description: "".to_string(),
                reference: "".to_string(),
                manifest: ProviderManifest {
                    metadata: ProviderMetaData {
                        name: "helm-3".to_string(),
                    },
                    api_version: "".to_string(),
                    kind: "".to_string(),
                    spec: ProviderSpec {
                        provider: "helm".to_string(),
                        alias: Some("us-east-1".to_string()),
                        version: None,
                        description: "".to_string(),
                        reference: "".to_string(),
                    },
                },
                tf_variables: Vec::with_capacity(0),
                tf_extra_environment_variables: Vec::with_capacity(0),
                s3_key: "".to_string(),
                ..Default::default()
            },
            ProviderResp {
                name: "aws2".to_string(),
                version: "1.0.0".to_string(),
                timestamp: "".to_string(),
                description: "".to_string(),
                reference: "".to_string(),
                manifest: ProviderManifest {
                    metadata: ProviderMetaData {
                        name: "aws-5".to_string(),
                    },
                    api_version: "".to_string(),
                    kind: "".to_string(),
                    spec: ProviderSpec {
                        provider: "aws".to_string(),
                        alias: Some("us-east-1".to_string()),
                        version: None,
                        description: "".to_string(),
                        reference: "".to_string(),
                    },
                },
                tf_variables: Vec::with_capacity(0),
                tf_extra_environment_variables: Vec::with_capacity(0),
                s3_key: "".to_string(),
                ..Default::default()
            },
        ];
        validate_providers(&tf_providers);
    }

    #[test]
    fn test_validate_ok_same_name_different_alias() {
        let tf_providers = vec![
            ProviderResp {
                name: "aws1".to_string(),
                version: "1.0.0".to_string(),
                timestamp: "".to_string(),
                description: "".to_string(),
                reference: "".to_string(),
                manifest: ProviderManifest {
                    metadata: ProviderMetaData {
                        name: "aws-5".to_string(),
                    },
                    api_version: "".to_string(),
                    kind: "".to_string(),
                    spec: ProviderSpec {
                        provider: "aws".to_string(),
                        alias: Some("us-east-1".to_string()),
                        version: None,
                        description: "".to_string(),
                        reference: "".to_string(),
                    },
                },
                tf_variables: Vec::with_capacity(0),
                tf_extra_environment_variables: Vec::with_capacity(0),
                s3_key: "".to_string(),
                ..Default::default()
            },
            ProviderResp {
                name: "aws2".to_string(),
                version: "1.0.0".to_string(),
                timestamp: "".to_string(),
                description: "".to_string(),
                reference: "".to_string(),
                manifest: ProviderManifest {
                    metadata: ProviderMetaData {
                        name: "aws-5".to_string(),
                    },
                    api_version: "".to_string(),
                    kind: "".to_string(),
                    spec: ProviderSpec {
                        provider: "aws".to_string(),
                        alias: Some("us-east-2".to_string()),
                        version: None,
                        description: "".to_string(),
                        reference: "".to_string(),
                    },
                },
                tf_variables: Vec::with_capacity(0),
                tf_extra_environment_variables: Vec::with_capacity(0),
                s3_key: "".to_string(),
                ..Default::default()
            },
        ];
        validate_providers(&tf_providers);
    }

    #[test]
    #[should_panic]
    fn test_validate_panic_on_duplicate_config_name() {
        let tf_providers = vec![
            ProviderResp {
                name: "aws1".to_string(),
                version: "1.0.0".to_string(),
                timestamp: "".to_string(),
                description: "".to_string(),
                reference: "".to_string(),
                manifest: ProviderManifest {
                    metadata: ProviderMetaData {
                        name: "aws-5".to_string(),
                    },
                    api_version: "".to_string(),
                    kind: "".to_string(),
                    spec: ProviderSpec {
                        provider: "aws".to_string(),
                        alias: Some("us-east-1".to_string()),
                        version: None,
                        description: "".to_string(),
                        reference: "".to_string(),
                    },
                },
                tf_variables: Vec::with_capacity(0),
                tf_extra_environment_variables: Vec::with_capacity(0),
                s3_key: "".to_string(),
                ..Default::default()
            },
            ProviderResp {
                name: "aws2".to_string(),
                version: "1.0.0".to_string(),
                timestamp: "".to_string(),
                description: "".to_string(),
                reference: "".to_string(),
                manifest: ProviderManifest {
                    metadata: ProviderMetaData {
                        name: "aws-5".to_string(),
                    },
                    api_version: "".to_string(),
                    kind: "".to_string(),
                    spec: ProviderSpec {
                        provider: "aws".to_string(),
                        alias: Some("us-east-1".to_string()),
                        version: None,
                        description: "".to_string(),
                        reference: "".to_string(),
                    },
                },
                tf_variables: Vec::with_capacity(0),
                tf_extra_environment_variables: Vec::with_capacity(0),
                s3_key: "".to_string(),
                ..Default::default()
            },
        ];
        validate_providers(&tf_providers);
    }
}
