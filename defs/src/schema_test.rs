use heck::{ToSnakeCase, ToUpperCamelCase};
use serde::{de::DeserializeOwned, Serialize};
use std::{
    any::type_name,
    fs,
    path::{Path, PathBuf},
};

use crate::{ApiInfraPayload, DeploymentResp, EventData, ModuleResp, ProviderResp};

fn struct_name<T>() -> String {
    let type_name = type_name::<T>();
    type_name
        .split("::")
        .last()
        .unwrap_or(type_name)
        .to_string()
        .to_snake_case()
}

fn schema_dir<T>() -> PathBuf {
    Path::new("schema_test").join(struct_name::<T>())
}

fn check_schema_evolution<T>()
where
    T: Serialize + DeserializeOwned + Default,
{
    let struct_name = struct_name::<T>();
    let schema_dir = schema_dir::<T>();
    let dir = fs::read_dir(&schema_dir).unwrap_or_else(|e| {
        panic!(
            "failed to read schema test dir {}: {}",
            schema_dir.display(),
            e
        )
    });
    let mut entries: Vec<_> = dir
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|ft| ft.is_file()).unwrap_or(false))
        .map(|e| e.path())
        .collect();
    entries.sort_by_key(|p| p.file_name().unwrap().to_owned());

    if entries.is_empty() {
        panic!("no files in {}", schema_dir.display());
    }

    let mut last_contents = None;
    for path in &entries {
        let name = path.file_name().unwrap().to_string_lossy();
        let contents =
            fs::read_to_string(path).unwrap_or_else(|e| panic!("failed to read {}: {}", name, e));
        let _resp: T = serde_json::from_str(&contents)
            .unwrap_or_else(|e| panic!("failed to deserialize {}: {}", name, e));
        last_contents = Some(contents.clone());
    }

    let last_json = last_contents.unwrap();
    let default_json = serde_json::to_string_pretty(&T::default()).expect("serialize default");
    if last_json != default_json {
        panic!(
                "last file {} does not match {}::default() (as serialized JSON), you need to add new generation using 'generate_new_{}'",
                entries
                    .last()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy(),
                &struct_name.to_upper_camel_case(),
                &struct_name,
            );
    }
}

fn create_new_generation<T>()
where
    T: Serialize + Default,
{
    let struct_name = struct_name::<T>();
    let schema_dir = schema_dir::<T>();
    let resp = T::default();
    let json = serde_json::to_string_pretty(&resp)
        .unwrap_or_else(|e| panic!("failed to serialize {} : {}", &struct_name, e));
    fs::create_dir_all(&schema_dir)
        .unwrap_or_else(|e| panic!("failed to create {} : {}", schema_dir.display(), e));

    let last_file = fs::read_dir(&schema_dir)
        .unwrap_or_else(|e| {
            panic!(
                "failed to read schema test dir {}: {}",
                schema_dir.display(),
                e
            )
        })
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|ft| ft.is_file()).unwrap_or(false))
        .filter_map(|e| {
            let binding = e.file_name();
            let name = binding.to_string_lossy();
            let num = name
                .strip_prefix(&format!("{}_gen_", &struct_name))?
                .strip_suffix(".json")?;
            num.parse::<u32>().ok().map(|n| (n, e.path()))
        })
        .max_by_key(|(n, _)| *n);

    if let Some((_, path)) = &last_file {
        let existing = fs::read_to_string(path)
            .expect(&format!("read last generation for {} file", &struct_name));
        if existing == json {
            panic!(
                "file already exists: default {} matches {}",
                type_name::<T>(),
                path.display(),
            );
        }
    }

    let next_num = last_file.map(|(n, _)| n + 1).unwrap_or(0);
    let name = format!("{}_gen_{:04}.json", &struct_name, next_num);
    let path = schema_dir.join(name);
    fs::write(&path, json).expect(&format!("Failed to write {}", path.display()));
}

#[test]
fn module_resp_evolution() {
    check_schema_evolution::<ModuleResp>();
}

#[test]
#[ignore]
fn generate_new_module_resp() {
    create_new_generation::<ModuleResp>();
}

#[test]
fn provider_resp_evolution() {
    check_schema_evolution::<ProviderResp>();
}

#[test]
#[ignore]
fn generate_new_provider_resp() {
    create_new_generation::<ProviderResp>();
}

#[test]
fn event_data_evolution() {
    check_schema_evolution::<EventData>();
}

#[test]
#[ignore]
fn generate_new_event_data() {
    create_new_generation::<EventData>();
}

#[test]
fn api_infra_payload_evolution() {
    check_schema_evolution::<ApiInfraPayload>();
}

#[test]
#[ignore]
fn generate_new_api_infra_payload() {
    create_new_generation::<ApiInfraPayload>();
}

#[test]
fn deployment_resp_evolution() {
    check_schema_evolution::<DeploymentResp>();
}

#[test]
#[ignore]
fn generate_new_deployment_resp() {
    create_new_generation::<DeploymentResp>();
}
