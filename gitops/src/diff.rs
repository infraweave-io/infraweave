use crate::defs::{FileChange, ProcessedFiles};
use crate::git_utils::{get_changed_files, get_file_content};
use std::env;

/// Detect changed YAML files between two git references and build ProcessedFiles
pub fn get_diff(before_ref: &str, after_ref: &str) -> Result<ProcessedFiles, String> {
    let changes = get_changed_files(before_ref, after_ref)?;

    // Apply path prefix filter if configured
    let path_prefix = env::var("FILE_PATH_PREFIX").ok();
    let filtered_changes: Vec<(String, String)> = if let Some(ref prefix_env) = path_prefix {
        let prefixes: Vec<&str> = prefix_env.split(',').map(|s| s.trim()).collect();
        println!("Filtering files with prefixes: {:?}", prefixes);

        changes
            .into_iter()
            .filter(|(_, file_path)| prefixes.iter().any(|prefix| file_path.starts_with(prefix)))
            .collect()
    } else {
        changes
    };

    let mut active_files = Vec::new();
    let mut deleted_files = Vec::new();

    for (status, file_path) in filtered_changes {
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

    Ok(ProcessedFiles {
        active_files,
        deleted_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::{FileChange, ProcessedFiles};

    #[test]
    fn test_path_prefix_filtering() {
        // Test the path filtering logic in isolation
        let files = [
            ("A", "claims/bucket.yaml"),
            ("A", "modules/vpc.yaml"),
            ("A", "stacks/infrastructure.yaml"),
            ("A", "docs/README.md"),
        ];

        // Simulate FILE_PATH_PREFIX="claims/,modules/"
        let prefixes = ["claims/", "modules/"];

        let filtered: Vec<_> = files
            .into_iter()
            .filter(|(_, path)| prefixes.iter().any(|prefix| path.starts_with(prefix)))
            .collect();

        assert_eq!(filtered.len(), 2);
        assert!(filtered
            .iter()
            .any(|(_, p)| p.contains("claims/bucket.yaml")));
        assert!(filtered.iter().any(|(_, p)| p.contains("modules/vpc.yaml")));
        assert!(!filtered.iter().any(|(_, p)| p.contains("stacks/")));
        assert!(!filtered.iter().any(|(_, p)| p.contains("docs/")));
    }

    #[test]
    fn test_file_status_classification() {
        // Test that we correctly classify file statuses
        let statuses = [
            ("A", true),  // Added - should be in active_files
            ("M", true),  // Modified - should be in both active and deleted
            ("D", false), // Deleted - should only be in deleted_files
            ("R", false), // Renamed - should be ignored
        ];

        for (status, should_be_active) in statuses {
            let is_active = matches!(status, "A" | "M");
            assert_eq!(is_active, should_be_active);
        }
    }

    #[test]
    fn test_file_change_structure() {
        // Test that FileChange can be created correctly
        let file = FileChange {
            path: "claims/test.yaml".to_string(),
            content: "apiVersion: infraweave.io/v1\nkind: S3Bucket".to_string(),
        };

        assert_eq!(file.path, "claims/test.yaml");
        assert!(file.content.contains("apiVersion"));
    }

    #[test]
    fn test_processed_files_empty() {
        // Test empty ProcessedFiles
        let processed = ProcessedFiles {
            active_files: vec![],
            deleted_files: vec![],
        };

        assert_eq!(processed.active_files.len(), 0);
        assert_eq!(processed.deleted_files.len(), 0);
    }

    #[test]
    fn test_processed_files_with_data() {
        // Test ProcessedFiles with actual data
        let active = FileChange {
            path: "claims/bucket.yaml".to_string(),
            content: "apiVersion: infraweave.io/v1\nkind: S3Bucket".to_string(),
        };

        let deleted = FileChange {
            path: "claims/old-bucket.yaml".to_string(),
            content: "apiVersion: infraweave.io/v1\nkind: S3Bucket".to_string(),
        };

        let processed = ProcessedFiles {
            active_files: vec![active],
            deleted_files: vec![deleted],
        };

        assert_eq!(processed.active_files.len(), 1);
        assert_eq!(processed.deleted_files.len(), 1);
        assert_eq!(processed.active_files[0].path, "claims/bucket.yaml");
        assert_eq!(processed.deleted_files[0].path, "claims/old-bucket.yaml");
    }

    #[test]
    #[ignore] // Requires git repository with commits
    fn test_get_diff_integration() {
        // Integration test - requires actual git repo
        // Run with: cargo test -- --ignored

        // This assumes you're in a git repo with at least one commit
        let result = get_diff("HEAD~1", "HEAD");
        assert!(result.is_ok());
    }

    /// Test: Renaming a file with a small content change (metadata name) triggers git rename status.
    /// The diff should still detect both the old file (deleted) and new file (added).
    #[test]
    #[serial_test::serial]
    fn test_rename_status_diff() {
        use super::get_diff;
        use std::process::Command;

        let temp_dir = tempfile::tempdir().unwrap();
        let repo_path = temp_dir.path();

        let git = |args: &[&str]| {
            Command::new("git")
                .args(args)
                .current_dir(repo_path)
                .output()
                .expect("git command failed")
        };

        // Init repo
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@test.com"]);
        git(&["config", "user.name", "Test"]);

        // 1. Initial commit on main with firstclaim1.yaml
        std::fs::write(
            repo_path.join("firstclaim1.yaml"),
            r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: firstclaim1
spec:
  region: us-east-1
"#,
        )
        .unwrap();
        git(&["add", "."]);
        git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

        // 2. Rename to firstclaim2.yaml and change metadata name to firstclaim2
        //    This small change makes git report it as a rename (R status) rather than D+A
        std::fs::remove_file(repo_path.join("firstclaim1.yaml")).unwrap();
        std::fs::write(
            repo_path.join("firstclaim2.yaml"),
            r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: firstclaim2
spec:
  region: us-east-1
"#,
        )
        .unwrap();
        git(&["add", "."]);
        git(&[
            "commit",
            "--no-gpg-sign",
            "-m",
            "Rename firstclaim1 to firstclaim2",
        ]);

        // Verify git reports this as a rename (R status)
        let diff_output = Command::new("git")
            .args(&["diff", "--name-status", "-M", "HEAD~1", "HEAD"])
            .current_dir(repo_path)
            .output()
            .expect("git diff failed");
        let diff_stdout = String::from_utf8_lossy(&diff_output.stdout);
        assert!(
            diff_stdout.lines().any(|line| line.starts_with("R")),
            "Expected git to report a rename (R status), but got:\n{}",
            diff_stdout
        );

        // 3. Run diff between the two commits on main
        let original_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(repo_path).unwrap();

        let result = get_diff("HEAD~1", "HEAD");

        std::env::set_current_dir(original_dir).unwrap();

        let processed = result.expect("get_diff should succeed");

        // Should detect the new file (firstclaim2.yaml) as active
        assert_eq!(
            processed.active_files.len(),
            1,
            "Should have 1 active file. Got: {:?}",
            processed.active_files
        );
        assert_eq!(processed.active_files[0].path, "firstclaim2.yaml");
        assert!(
            processed.active_files[0]
                .content
                .contains("name: firstclaim2"),
            "Active file should have new metadata name. Got: {}",
            processed.active_files[0].content
        );

        // Should detect the old file (firstclaim1.yaml) as deleted
        assert_eq!(
            processed.deleted_files.len(),
            1,
            "Should have 1 deleted file. Got: {:?}",
            processed.deleted_files
        );
        assert_eq!(processed.deleted_files[0].path, "firstclaim1.yaml");
        assert!(
            processed.deleted_files[0]
                .content
                .contains("name: firstclaim1"),
            "Deleted file should have old metadata name. Got: {}",
            processed.deleted_files[0].content
        );
    }
}
