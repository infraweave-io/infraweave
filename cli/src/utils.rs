use env_common::interface::GenericCloudHandler;
use env_common::logic::{PROJECT_ID, REGION};
use env_defs::{CIRun, CloudProvider, ExtraData, JobDetails, Owner, Repository, User};
use http_client::{http_get_deployments, is_http_mode_enabled};
use inquire::{Select, Text};
use std::collections::HashSet;

async fn fetch_all_deployment_summaries() -> anyhow::Result<Vec<(String, String)>> {
    if is_http_mode_enabled() {
        let project = PROJECT_ID
            .get()
            .ok_or_else(|| anyhow::anyhow!("--project is required in HTTP mode"))?;
        let region = REGION
            .get()
            .ok_or_else(|| anyhow::anyhow!("--region is required in HTTP mode"))?;
        let items = http_get_deployments(project, region).await?;
        Ok(items
            .into_iter()
            .filter_map(|v| {
                let env = v.get("environment")?.as_str()?.to_string();
                let dep = v.get("deployment_id")?.as_str()?.to_string();
                Some((env, dep))
            })
            .collect())
    } else {
        let handler = current_region_handler().await;
        let deployments = handler.get_all_deployments("", false).await?;
        Ok(deployments
            .into_iter()
            .map(|d| (d.environment, d.deployment_id))
            .collect())
    }
}

pub fn get_environment(environment_arg: &str) -> String {
    if !environment_arg.contains('/') {
        format!("cli/{}", environment_arg)
    } else {
        environment_arg.to_string()
    }
}

pub async fn current_region_handler() -> GenericCloudHandler {
    // GenericCloudHandler::default() will automatically check for HTTP mode
    // and skip AWS SDK initialization if enabled
    GenericCloudHandler::default().await
}

pub async fn get_available_environments() -> anyhow::Result<Vec<String>> {
    let summaries = fetch_all_deployment_summaries().await?;
    let mut environments: Vec<String> = summaries
        .into_iter()
        .map(|(env, _)| env)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    environments.sort();
    Ok(environments)
}

pub async fn get_available_deployments(environment: &str) -> anyhow::Result<Vec<String>> {
    let summaries = fetch_all_deployment_summaries().await?;
    let mut deployment_ids: Vec<String> = summaries
        .into_iter()
        .filter(|(env, _)| env == environment)
        .map(|(_, dep)| dep)
        .collect();
    deployment_ids.sort();
    Ok(deployment_ids)
}

pub async fn prompt_select_environment() -> anyhow::Result<String> {
    let environments = get_available_environments().await?;

    if environments.is_empty() {
        anyhow::bail!("No environments found. Please specify environment in the command instead.");
    }

    let selected = Select::new("Select an environment:", environments)
        .prompt()
        .map_err(|e| anyhow::anyhow!("Failed to select environment: {}", e))?;

    Ok(selected)
}

pub async fn prompt_select_deployment(environment: &str) -> anyhow::Result<String> {
    let deployments = get_available_deployments(environment).await?;

    if deployments.is_empty() {
        anyhow::bail!("No deployments found in environment '{}'", environment);
    }

    let selected = Select::new("Select a deployment:", deployments)
        .prompt()
        .map_err(|e| anyhow::anyhow!("Failed to select deployment: {}", e))?;

    Ok(selected)
}

pub async fn resolve_environment_id(environment_id: Option<String>) -> String {
    match environment_id {
        Some(id) => id,
        None => match prompt_select_environment().await {
            Ok(env) => env,
            Err(e) => {
                eprintln!("Error selecting environment: {}", e);
                std::process::exit(1);
            }
        },
    }
}

pub async fn resolve_environment_id_for_new_deployment(environment_id: Option<String>) -> String {
    if let Some(id) = environment_id {
        return id;
    }
    match Text::new("Environment id (namespace):")
        .with_default("default")
        .with_help_message("Used as the `cli/<namespace>` environment for this deployment")
        .prompt()
    {
        Ok(env) => env,
        Err(e) => {
            eprintln!("Error reading environment: {}", e);
            std::process::exit(1);
        }
    }
}

/// Resolve environment and deployment IDs together, filtering environments when deployment_id is provided
pub async fn resolve_environment_and_deployment(
    environment_id: Option<String>,
    deployment_id: Option<String>,
) -> (String, String) {
    // deployment_id should be lowercased
    let deployment_id = deployment_id.map(|id| id.to_lowercase());

    match (deployment_id, environment_id) {
        // Both provided - use them directly
        (Some(dep_id), Some(env_id)) => (env_id, dep_id),

        // Deployment provided but not environment - filter environments by deployment
        (Some(dep_id), None) => {
            let env_id = match prompt_select_environment_for_deployment(&dep_id).await {
                Ok(env) => env,
                Err(e) => {
                    eprintln!("Error selecting environment: {}", e);
                    std::process::exit(1);
                }
            };
            (env_id, dep_id)
        }

        // Environment provided but not deployment - prompt for deployment in that environment
        (None, Some(env_id)) => {
            let env = get_environment(&env_id);
            let dep_id = match prompt_select_deployment(&env).await {
                Ok(dep) => dep.to_lowercase(),
                Err(e) => {
                    eprintln!("Error selecting deployment: {}", e);
                    std::process::exit(1);
                }
            };
            (env_id, dep_id)
        }

        // Neither provided - prompt for environment first, then deployment
        (None, None) => {
            let env_id = match prompt_select_environment().await {
                Ok(env) => env,
                Err(e) => {
                    eprintln!("Error selecting environment: {}", e);
                    std::process::exit(1);
                }
            };
            let env = get_environment(&env_id);
            let dep_id = match prompt_select_deployment(&env).await {
                Ok(dep) => dep.to_lowercase(),
                Err(e) => {
                    eprintln!("Error selecting deployment: {}", e);
                    std::process::exit(1);
                }
            };
            (env_id, dep_id)
        }
    }
}

async fn prompt_select_environment_for_deployment(deployment_id: &str) -> anyhow::Result<String> {
    let summaries = fetch_all_deployment_summaries().await?;
    let mut environments: Vec<String> = summaries
        .into_iter()
        .filter(|(_, dep)| dep == deployment_id)
        .map(|(env, _)| env)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    if environments.is_empty() {
        anyhow::bail!(
            "No environments found containing deployment '{}'. Please check the deployment ID.",
            deployment_id
        );
    }

    environments.sort();

    let selected = Select::new("Select an environment:", environments)
        .prompt()
        .map_err(|e| anyhow::anyhow!("Failed to select environment: {}", e))?;

    Ok(selected)
}

pub async fn resolve_deployment_id(deployment_id: Option<String>, environment: &str) -> String {
    match deployment_id {
        Some(id) => id,
        None => match prompt_select_deployment(environment).await {
            Ok(dep) => dep,
            Err(e) => {
                eprintln!("Error selecting deployment: {}", e);
                std::process::exit(1);
            }
        },
    }
}

pub fn get_extra_data_from_env() -> ExtraData {
    if std::env::var("GITHUB_ACTIONS").is_ok() {
        let actor = std::env::var("GITHUB_ACTOR").unwrap_or_else(|_| "unknown".to_string());
        let repository =
            std::env::var("GITHUB_REPOSITORY").unwrap_or_else(|_| "unknown/unknown".to_string());

        let (owner_login, repo_name) = match repository.split_once('/') {
            Some((owner, repo)) => (owner.to_string(), repo.to_string()),
            None => ("unknown".to_string(), repository.clone()),
        };

        let include_sha = std::env::var("INFRAWEAVE_INCLUDE_SHA")
            .ok()
            .and_then(|v| v.parse::<bool>().ok())
            .unwrap_or(false);
        let include_user = std::env::var("INFRAWEAVE_INCLUDE_USER")
            .ok()
            .and_then(|v| v.parse::<bool>().ok())
            .unwrap_or(false);

        let commit_sha = if include_sha {
            std::env::var("GITHUB_SHA").unwrap_or_else(|_| "unknown".to_string())
        } else {
            "disabled".to_string()
        };

        let user = if include_user {
            User {
                email: format!("{}@users.noreply.github.com", actor),
                name: actor.clone(),
                username: actor.clone(),
                profile_url: format!("https://github.com/{}", actor),
            }
        } else {
            User {
                email: "disabled".to_string(),
                name: "disabled".to_string(),
                username: "disabled".to_string(),
                profile_url: "disabled".to_string(),
            }
        };

        return ExtraData::CI(CIRun {
            repository: Repository {
                owner: Owner { login: owner_login },
                name: repo_name,
                full_name: repository,
            },
            job_details: JobDetails {
                region: "OVERRIDE".to_string(),
                environment: "OVERRIDE".to_string(),
                deployment_id: "OVERRIDE".to_string(),
                job_id: "OVERRIDE".to_string(),
                change_type: "OVERRIDE".to_string(),
                file_path: "N/A".to_string(),
                status: "OVERRIDE".to_string(),
                error_text: "OVERRIDE".to_string(),
            },
            user,
            commit_sha,
        });
    }
    ExtraData::None
}

/// A project as shown in the project prompt: "name (id)".
struct ProjectChoice(env_defs::ProjectData);

impl std::fmt::Display for ProjectChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.name.is_empty() || self.0.name == self.0.project_id {
            write!(f, "{}", self.0.project_id)
        } else {
            write!(f, "{} ({})", self.0.name, self.0.project_id)
        }
    }
}

/// In HTTP mode, set the project (and, when `region` is passed, the region) a
/// command needs: from its flags, PROJECT_ID / AWS_REGION, or, on a terminal,
/// by type-to-filter prompts over the caller's projects and their regions.
/// Without a terminal it exits with the usage error, as before.
pub async fn resolve_http_project_and_region(
    project: &Option<String>,
    region: Option<&Option<String>>,
    command_name: &str,
) {
    use std::io::IsTerminal;

    if let Some(p) = project {
        let _ = PROJECT_ID.set(p.clone());
    }
    if let Some(region) = region {
        if let Some(r) = region.clone().or_else(|| std::env::var("AWS_REGION").ok()) {
            let _ = REGION.set(r);
        }
    }

    let need_project = PROJECT_ID.get().is_none();
    let need_region = region.is_some() && REGION.get().is_none();
    if !need_project && !need_region {
        return;
    }

    if !(std::io::stdin().is_terminal() && std::io::stderr().is_terminal()) {
        if need_project {
            eprintln!(
                "Error: --project is required for '{}' in HTTP mode.\n\
                 Usage: infraweave <cmd> --project <project-id>",
                command_name
            );
        } else {
            eprintln!(
                "Error: --region is required for '{}' in HTTP mode.\n\
                 Usage: infraweave {} --region <region>\n\n\
                 Alternatively, set the AWS_REGION environment variable.",
                command_name, command_name
            );
        }
        std::process::exit(1);
    }

    let mut projects = crate::commands::exit_on_err(crate::commands::fetch_all_projects().await);
    projects.sort_by(|a, b| a.name.cmp(&b.name).then(a.project_id.cmp(&b.project_id)));

    if need_project {
        if projects.is_empty() {
            eprintln!("Error: no projects are available to you; pass --project <project-id>.");
            std::process::exit(1);
        }
        let choices = projects.iter().cloned().map(ProjectChoice).collect();
        let selected = Select::new("Project (type to filter):", choices)
            .with_page_size(15)
            .prompt()
            .unwrap_or_else(|_| std::process::exit(1));
        let _ = PROJECT_ID.set(selected.0.project_id);
    }

    if need_region {
        let project_id = PROJECT_ID.get().expect("project resolved above");
        let mut regions = projects
            .iter()
            .find(|p| &p.project_id == project_id)
            .map(|p| p.regions.clone())
            .unwrap_or_default();
        regions.sort();
        let selected = match regions.len() {
            // A project from --project that is not in the list, or has no regions.
            0 => Text::new("Region:")
                .prompt()
                .unwrap_or_else(|_| std::process::exit(1)),
            1 => {
                eprintln!("Region: {}", regions[0]);
                regions.remove(0)
            }
            _ => Select::new("Region (type to filter):", regions)
                .prompt()
                .unwrap_or_else(|_| std::process::exit(1)),
        };
        let _ = REGION.set(selected);
    }
}
