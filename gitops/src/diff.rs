use crate::defs::{FileChange, ProcessedFiles};
use crate::git_utils::{
    get_changed_files, get_file_content, get_merge_base, has_updates_on_default,
};
use std::env;

/// Filter changes by path prefix if FILE_PATH_PREFIX environment variable is set
fn filter_changes_by_path_prefix(changes: Vec<(String, String)>) -> Vec<(String, String)> {
    let path_prefix = env::var("FILE_PATH_PREFIX").ok();
    if let Some(ref prefix_env) = path_prefix {
        let prefixes: Vec<&str> = prefix_env.split(',').map(|s| s.trim()).collect();
        println!("Filtering files with prefixes: {:?}", prefixes);

        changes
            .into_iter()
            .filter(|(_, file_path)| prefixes.iter().any(|prefix| file_path.starts_with(prefix)))
            .collect()
    } else {
        changes
    }
}

/// Process file changes and return active and deleted file contents
fn process_file_changes(
    changes: Vec<(String, String)>,
    before_ref: &str,
    after_ref: &str,
) -> (Vec<FileChange>, Vec<FileChange>) {
    let mut active_files = Vec::new();
    let mut deleted_files = Vec::new();

    for (status, file_path) in changes {
        match status.as_str() {
            "A" | "M" => {
                // Added or modified files - get content at after_ref
                match get_file_content(&file_path, after_ref) {
                    Ok(content) => {
                        active_files.push(FileChange {
                            path: file_path.clone(),
                            content,
                        });

                        // For modified files, also get the before content
                        if status == "M" {
                            if let Ok(before_content) = get_file_content(&file_path, before_ref) {
                                deleted_files.push(FileChange {
                                    path: file_path,
                                    content: before_content,
                                });
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("Warning: Could not get content for {}: {}", file_path, e);
                    }
                }
            }
            "D" => {
                // Deleted files - get content at before_ref
                match get_file_content(&file_path, before_ref) {
                    Ok(content) => {
                        deleted_files.push(FileChange {
                            path: file_path,
                            content,
                        });
                    }
                    Err(e) => {
                        eprintln!("Warning: Could not get content for {}: {}", file_path, e);
                    }
                }
            }
            _ => {
                // Ignore other statuses (R for renamed, etc.)
                eprintln!("Ignoring file with status {}: {}", status, file_path);
            }
        }
    }

    (active_files, deleted_files)
}

fn check_rebase_required(
    changed_files: &[(String, String)],
    merge_base: &str,
    before_ref: &str,
) -> Result<(), anyhow::Error> {
    let mut conflicts: Vec<String> = Vec::new();

    for (_, file) in changed_files {
        if let Err(err) =
            has_updates_on_default(file.clone(), merge_base.to_string(), before_ref.to_string())
        {
            conflicts.push(err.to_string());
        }
    }

    if !conflicts.is_empty() {
        return Err(anyhow::anyhow!(
            "Please rebase your branch so we can produce an accurate plan:\n  {}",
            conflicts.join("\n  ")
        ));
    }

    Ok(())
}

/// Detect changed YAML files between two git references and build ProcessedFiles
pub fn get_diff(before_ref: &str, after_ref: &str) -> Result<ProcessedFiles, String> {
    let changed_files = get_changed_files(before_ref, after_ref, true)?;
    let filtered_changes = filter_changes_by_path_prefix(changed_files);

    // Compute merge-base to check if main has moved forward since we branched
    let merge_base = get_merge_base(before_ref, after_ref)?;

    // Check if any files have updates on the default branch that haven't been rebased
    check_rebase_required(&filtered_changes, &merge_base, before_ref)
        .map_err(|err| err.to_string())?;

    let (active_files, deleted_files) =
        process_file_changes(filtered_changes, &merge_base, after_ref);

    Ok(ProcessedFiles {
        active_files,
        deleted_files,
    })
}
