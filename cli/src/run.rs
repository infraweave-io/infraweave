use anyhow::Result;
use env_common::{interface::GenericCloudHandler, logic::run_claim};
use env_defs::{DeploymentManifest, ExtraData};

use crate::utils::get_extra_data_from_env;
use serde::Deserialize;
use std::vec;

use crate::{follow_execution, ClaimJobStruct};

pub async fn run_claim_file(
    environment: &str,
    claim: &str,
    command: &str,
    store_files: bool,
    destroy: bool,
    follow: bool,
    extra_flags: Vec<String>,
) -> Result<(), anyhow::Error> {
    // Read claim yaml file:
    let file_content = tokio::fs::read_to_string(claim)
        .await
        .expect("Failed to read claim file");

    // Parse multiple YAML documents
    let claims: Vec<serde_yaml::Value> = serde_yaml::Deserializer::from_str(&file_content)
        .map(|doc| serde_yaml::Value::deserialize(doc).unwrap_or("".into()))
        .collect();

    // job_id, deployment_id, environment
    let mut job_ids: Vec<ClaimJobStruct> = Vec::new();
    let realname = whoami::realname().unwrap_or_else(|_| "unknown".to_string());
    let devicename = whoami::devicename().unwrap_or_else(|_| "unknown".to_string());
    let mut reference_fallback: String = format!("{}@{}", realname, devicename);

    log::info!("Applying {} claims in file", claims.len());
    let mut run_errors: Vec<(String, anyhow::Error)> = Vec::new();

    let mut extra_data = get_extra_data_from_env();
    if let ExtraData::CI(ref mut ci) = extra_data {
        let file_path = &claim.to_string();
        let repo_name = &ci.repository.full_name;

        ci.job_details.file_path = file_path.to_string();
        // If we have everything we need to build a better reference, do that
        if !ci.repository.full_name.is_empty() && !ci.job_details.file_path.is_empty() {
            reference_fallback =
                format!("https://github.com/{}/blob/main/{}", repo_name, file_path);
        }
    }

    for yaml in claims.iter() {
        let mut flags = if destroy {
            vec!["-destroy".to_string()]
        } else {
            vec![]
        };
        flags.extend(extra_flags.clone());
        let deployment_manifest: DeploymentManifest = serde_yaml::from_value(yaml.clone())?;
        let region = &deployment_manifest.spec.region;
        let (job_id, deployment_id) = match run_claim(
            &GenericCloudHandler::region(region).await,
            yaml,
            environment,
            command,
            flags,
            extra_data.clone(),
            &reference_fallback,
        )
        .await
        {
            Ok((job_id, deployment_id, _)) => (job_id, deployment_id),
            Err(e) => {
                let error_msg = format!("Failed to run a manifest in claim {}: {}", claim, e);
                println!("{}", error_msg);
                run_errors.push((claim.to_string(), e));
                continue;
            }
        };
        job_ids.push(ClaimJobStruct {
            job_id,
            deployment_id,
            environment: environment.to_string(),
            region: region.to_string(),
        });
    }

    for claim_job in &job_ids {
        println!(
            "Started {} job: {} in {} (job id: {})",
            command, claim_job.deployment_id, claim_job.environment, claim_job.job_id
        );
    }

    if !run_errors.is_empty() {
        let error_msg = run_errors
            .iter()
            .map(|(claim, err)| format!("  - {}: {}", claim, err))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(anyhow::anyhow!(
            "Failed to process {} claim(s):\n{}",
            run_errors.len(),
            error_msg
        ));
    }

    if job_ids.is_empty() {
        println!("No jobs to run");
        return Ok(());
    }

    // Warn if user wants to store files but opted out of following
    if store_files && !follow {
        eprintln!(
            "Warning: --store-files requires streaming progress (don't pass --no-follow). Files will not be stored."
        );
    }

    if follow {
        let tables = match follow_execution(&job_ids, command).await {
            Ok(tables) => tables,
            Err(e) => {
                println!("Failed to follow {}: {}", command, e);
                return Err(e);
            }
        };

        if store_files {
            if !tables.overview.is_empty() {
                tokio::fs::write("overview.txt", tables.overview)
                    .await
                    .expect("Failed to write overview file");
                println!("Overview written to overview.txt");
            }

            if !tables.std_output.is_empty() {
                tokio::fs::write("std_output.txt", tables.std_output)
                    .await
                    .expect("Failed to write std output file");
                println!("Std output written to std_output.txt");
            }

            if command == "plan" && !tables.violations.is_empty() {
                tokio::fs::write("violations.txt", tables.violations)
                    .await
                    .expect("Failed to write violations file");
                println!("Violations written to violations.txt");
            }
        }
    }
    Ok(())
}
