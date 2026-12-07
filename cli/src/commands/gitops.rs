use anyhow::anyhow;
use env_defs::DeploymentManifest;
use gitops::{get_diff, group_files_by_manifest, GroupKey};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    process::Command,
};

fn get_current_branch() -> Result<String, String> {
    let output = Command::new("git")
        .args(&["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .map_err(|e| format!("Failed to get current branch: {}", e))?;

    if !output.status.success() {
        return Err("Failed to get current branch".to_string());
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn get_default_branch() -> Result<String, String> {
    let output = Command::new("git")
        .args(&["symbolic-ref", "refs/remotes/origin/HEAD", "--short"])
        .output()
        .map_err(|e| format!("Failed to get default branch: {}", e))?;

    if !output.status.success() {
        // Fallback to "main"
        return Ok("main".to_string());
    }

    let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
    // Remove "origin/" prefix if present
    Ok(branch.trim_start_matches("origin/").to_string())
}

pub fn get_yaml_files(repo_path: Option<&std::path::Path>) -> Result<Vec<String>, anyhow::Error> {
    let mut cmd = Command::new("git");
    cmd.args(&["ls-files", "*.yaml", "*.yml"]);
    if let Some(path) = repo_path {
        cmd.current_dir(path);
    }
    if let Ok(output) = cmd.output() {
        let paths: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|path| path.to_string())
            .collect();

        return Ok(paths);
    };
    return Err(anyhow::anyhow!("Failed to get yaml files in repository."));
}

fn is_infraweave_claim(content: &str) -> bool {
    if let Ok(yaml) = serde_yaml::from_str::<serde_yaml::Value>(content) {
        if let Some(api_version) = yaml.get("apiVersion").and_then(|v| v.as_str()) {
            return api_version == "infraweave.io/v1";
        }
    }
    false
}

fn build_unique_key(content: &str, path: &str) -> Result<(String, String, String), anyhow::Error> {
    let yaml: serde_yaml::Value = serde_yaml::from_str(content)?;

    let kind = yaml
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing kind in claim: {}", path))?
        .to_string();

    let name = yaml
        .get("metadata")
        .and_then(|m| m.get("name"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing metadata.name in claim: {}", path))?
        .to_string();

    let region = yaml
        .get("spec")
        .and_then(|s| s.get("region"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("missing spec.region in claim: {}", path))?
        .to_string();

    Ok((kind, name, region))
}

pub fn check_unique_keys(
    yaml_paths: Vec<String>,
    repo_path: Option<&std::path::Path>,
) -> Result<HashMap<String, Vec<anyhow::Error>>, anyhow::Error> {
    // kind, metadata, region -> the combination has to be unique for each claim
    // Map key -> first path that used it (so we can mark both files on duplicate)
    let mut key_to_path: HashMap<(String, String, String), String> = HashMap::new();
    let mut claim_errors: HashMap<String, Vec<anyhow::Error>> = HashMap::new();

    for path in yaml_paths {
        claim_errors.insert(path.clone(), Vec::new());

        let path_arg = format!("HEAD:{}", &path);

        let mut cmd = Command::new("git");
        cmd.args(&["show", &path_arg]);
        if let Some(rp) = repo_path {
            cmd.current_dir(rp);
        }
        let output = cmd
            .output()
            .map_err(|e| anyhow!("Failed to read {}: {}", path, e))?;

        let content = String::from_utf8_lossy(&output.stdout);

        if !is_infraweave_claim(&content) {
            continue;
        }

        let key = build_unique_key(&content, &path)?;

        if let Some(first_path) = key_to_path.get(&key) {
            // Mark BOTH files as having duplicate errors
            if let Some(errors) = claim_errors.get_mut(first_path) {
                // Only add error to first file if not already marked
                if errors.is_empty() {
                    errors.push(anyhow!(
                        "Non unique claim detected: {} conflicts with {}.",
                        first_path,
                        path
                    ));
                }
            }
            if let Some(errors) = claim_errors.get_mut(&path) {
                errors.push(anyhow!("Non unique claim detected in {}.", path.clone()));
            }
        } else {
            key_to_path.insert(key, path.clone());
        }
    }

    Ok(claim_errors)
}

pub(crate) fn check_iw_claim_parts(content: &str) -> Result<(), anyhow::Error> {
    let manifest = serde_yaml::from_str::<DeploymentManifest>(content)?;
    match (&manifest.spec.module_version, &manifest.spec.stack_version) {
        (Some(_), Some(_)) => {
            return Err(anyhow!(
                "Found both stackVersion and moduleVersion in claim"
            ))
        }
        (None, None) => {
            return Err(anyhow!(
                "Missing both stackVersion and moduleVersion in claim, exactly one is required"
            ))
        }
        _ => {}
    }
    Ok(())
}

// Needed to make sure that if there is a mistake in the claim we dont destroy infra accidentaly.
pub fn check_incorrect_claims(
    claim_map: &mut HashMap<String, Vec<anyhow::Error>>,
    repo_path: Option<&std::path::Path>,
) -> Result<(), anyhow::Error> {
    for (path, errors) in claim_map.iter_mut() {
        let path_arg = format!("HEAD:{}", path);

        let mut cmd = Command::new("git");
        cmd.args(&["show", &path_arg]);
        if let Some(rp) = repo_path {
            cmd.current_dir(rp);
        }
        let output = cmd
            .output()
            .map_err(|e| anyhow!("Failed to read {}: {}", path, e))?;

        let content = String::from_utf8_lossy(&output.stdout);

        if !is_infraweave_claim(&content) {
            continue;
        }

        if let Err(e) = check_iw_claim_parts(&content) {
            errors.push(anyhow!(
                "Incorrect claim found. Claim {} is missing: {}",
                path,
                e
            ));
        }
    }

    Ok(())
}

fn extract_all_manifest_keys(
    yaml_paths: Vec<String>,
    repo_path: Option<&std::path::Path>,
) -> Result<HashSet<GroupKey>, anyhow::Error> {
    let mut manifest_keys: HashSet<GroupKey> = HashSet::new();
    for path in yaml_paths {
        let path_arg = format!("HEAD:{}", path);
        let mut cmd = Command::new("git");
        cmd.args(&["show", &path_arg]);

        if let Some(rp) = repo_path {
            cmd.current_dir(rp);
        }

        let output = cmd
            .output()
            .map_err(|e| anyhow!("Failed to read {}: {}", path, e))?;

        let content = String::from_utf8_lossy(&output.stdout);

        if let Ok(manifest) = serde_yaml::from_str::<DeploymentManifest>(&content) {
            let group_key = GroupKey {
                api_version: manifest.api_version.clone(),
                kind: manifest.kind.clone(),
                name: manifest.metadata.name.clone(),
                namespace: manifest
                    .metadata
                    .namespace
                    .clone()
                    .unwrap_or_else(|| "default".to_string()),
                region: manifest.spec.region.clone(),
            };
            manifest_keys.insert(group_key);
        }
    }
    return Ok(manifest_keys);
}

pub fn validate_claims(
) -> Result<(HashSet<GroupKey>, HashMap<String, Vec<anyhow::Error>>), anyhow::Error> {
    let yaml_paths = get_yaml_files(None)?;
    let mut claim_error_map = check_unique_keys(yaml_paths.clone(), None)?;
    check_incorrect_claims(&mut claim_error_map, None)?;

    let existing_group_keys = extract_all_manifest_keys(yaml_paths, None)?;
    Ok((existing_group_keys, claim_error_map))
}

pub async fn handle_diff(before: &str, after: &str) {
    let (existing_group_keys, claim_errors) = match validate_claims() {
        Ok(validation_result) => validation_result,
        Err(e) => {
            eprintln!("Validation failed: {}", e);
            std::process::exit(1);
        }
    };

    // Get the diff between the two git references
    let processed = match get_diff(before, after) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Error getting diff: {}", e);
            std::process::exit(1);
        }
    };

    // Group files by manifest
    let groups = group_files_by_manifest(processed, existing_group_keys);

    // Priority: CURRENT_BRANCH env var (for CI/CD systems) > git command
    let current_branch = std::env::var("CURRENT_BRANCH")
        .ok()
        .or_else(|| get_current_branch().ok())
        .unwrap_or_else(|| "unknown".to_string());

    // Priority: DEFAULT_BRANCH env var (for CI/CD systems) > git command
    let default_branch = std::env::var("DEFAULT_BRANCH")
        .ok()
        .or_else(|| get_default_branch().ok())
        .unwrap_or_else(|| "main".to_string());

    let is_default_branch = current_branch == default_branch;

    // Convert to JSON output for GitHub Actions
    let mut json_output: Vec<_> = groups
        .iter()
        .map(|group| {
            let file_path = group
                .active
                .as_ref()
                .or(group.deleted.as_ref())
                .or(group.renamed.as_ref())
                .map(|(f, _)| f.path.clone())
                .unwrap_or_default();

            // Check for errors on this file path
            let errors: Vec<String> = claim_errors
                .get(&file_path)
                .map(|errs| errs.iter().map(|e| e.to_string()).collect())
                .unwrap_or_default();

            let (action, flags) = if !errors.is_empty() {
                ("error", vec![])
            } else if group.active.is_some() {
                if is_default_branch {
                    ("apply", vec![])
                } else {
                    ("plan", vec![])
                }
            } else if group.deleted.is_some() {
                if is_default_branch {
                    ("destroy", vec![])
                } else {
                    ("plan", vec!["--destroy".to_string()])
                }
            } else {
                ("rename", vec![])
            };

            let content = if let Some((_, yaml)) = &group.active {
                Some(yaml.clone())
            } else if let Some((_, yaml)) = &group.deleted {
                Some(yaml.clone())
            } else if let Some((_, yaml)) = &group.renamed {
                Some(yaml.clone())
            } else {
                None
            };

            json!({
                "name": group.key.name,
                "kind": group.key.kind,
                "namespace": group.key.namespace,
                "region": group.key.region,
                "apiVersion": group.key.api_version,
                "action": action,
                "flags": flags,
                "path": file_path,
                "content": content,
                "errors": errors
            })
        })
        .collect();

    // Collect paths already in output
    let output_paths: HashSet<String> = json_output
        .iter()
        .filter_map(|j| {
            j.get("path")
                .and_then(|p| p.as_str())
                .map(|s| s.to_string())
        })
        .collect();

    // Add entries for error files not already in output
    for (path, errors) in &claim_errors {
        if errors.is_empty() || output_paths.contains(path) {
            continue;
        }

        // Parse the file to get metadata
        let path_arg = format!("HEAD:{}", path);
        let output = tokio::process::Command::new("git")
            .args(&["show", &path_arg])
            .output()
            .await;

        let content = match output {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
            _ => continue,
        };

        let yaml: serde_yaml::Value = match serde_yaml::from_str(&content) {
            Ok(v) => v,
            Err(_) => continue,
        };

        let kind = yaml
            .get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown");
        let api_version = yaml
            .get("apiVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown");
        let name = yaml
            .get("metadata")
            .and_then(|m| m.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown");
        let namespace = yaml
            .get("metadata")
            .and_then(|m| m.get("namespace"))
            .and_then(|v| v.as_str())
            .unwrap_or("default");
        let region = yaml
            .get("spec")
            .and_then(|s| s.get("region"))
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown");

        let error_strings: Vec<String> = errors.iter().map(|e| e.to_string()).collect();

        json_output.push(json!({
            "name": name,
            "kind": kind,
            "namespace": namespace,
            "region": region,
            "apiVersion": api_version,
            "action": "error",
            "flags": Vec::<String>::new(),
            "path": path,
            "content": content,
            "errors": error_strings
        }));
    }

    // Output as compact JSON for GitHub Actions
    println!("{}", serde_json::to_string(&json_output).unwrap());
}
