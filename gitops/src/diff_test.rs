use super::diff::get_diff;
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

/// Tests that a modified file shows the correct before/after state when branch is rebased.
/// Uses the gh/merge/branch strategy where main does NOT move forward.
#[test]
#[serial_test::serial]
fn test_modified_file_shows_before_state() {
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

    // 1. Initial commit on main with base variables
    std::fs::write(
        repo_path.join("claim.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: TestResource
metadata:
  name: test
spec:
  region: us-east-1
  variables:
    cpu: 2
    memory: 512
    storage: 100
    baseVar1: exists in all versions
    baseVar2: also exists in all versions
    timeout: 30
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

    // 2. Feature branch adds variable
    git(&["checkout", "-b", "feature-branch"]);
    std::fs::write(
        repo_path.join("claim.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: TestResource
metadata:
  name: test
spec:
  region: us-east-1
  variables:
    featureOnly: added by feature branch
    cpu: 2
    memory: 512
    storage: 100
    baseVar1: exists in all versions
    baseVar2: also exists in all versions
    timeout: 30
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&[
        "commit",
        "--no-gpg-sign",
        "-m",
        "Feature branch: add featureOnly",
    ]);

    // 3. Simulate GitHub PR, create merge branch from feature, merge main into it
    git(&["checkout", "-b", "gh/merge/branch"]);
    git(&["merge", "main"]);

    // Main does NOT move forward - branch is properly rebased

    // 4. Checkout merge branch and run diff
    git(&["checkout", "gh/merge/branch"]);
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo_path).unwrap();

    let result = get_diff("main", "HEAD");

    std::env::set_current_dir(original_dir).unwrap();

    // Should PASS - branch is rebased
    let processed = result.expect("get_diff should succeed, branch is rebased");

    // Should have one active file (the feature branch version)
    assert_eq!(processed.active_files.len(), 1, "Should have 1 active file");
    assert_eq!(processed.active_files[0].path, "claim.yaml");
    assert!(
        processed.active_files[0].content.contains("featureOnly:"),
        "Active file should have featureOnly variable. Got: {}",
        processed.active_files[0].content
    );

    // Should have one deleted file (before state)
    assert_eq!(
        processed.deleted_files.len(),
        1,
        "Should have 1 deleted file (the before state)"
    );
    assert_eq!(processed.deleted_files[0].path, "claim.yaml");

    // Before state should NOT have featureOnly (that was added by feature branch)
    assert!(
        !processed.deleted_files[0].content.contains("featureOnly:"),
        "Before state should NOT have featureOnly variable. Got: {}",
        processed.deleted_files[0].content
    );
}

/// Simulates a GitHub PR CI where the feature branch is properly rebased.
/// This should pass the rebase check since main has NOT moved forward.
/// Uses same git strategy as rebase_check_fail but without main moving forward.
#[test]
#[serial_test::serial]
fn test_github_pr_rebased_branch_passes_check() {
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

    // 1. Add base file on main
    std::fs::write(
        repo_path.join("claim.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
  variables:
    baseVar: original-value
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

    // 2. Feature branch makes changes
    git(&["checkout", "-b", "feature-branch"]);
    std::fs::write(
        repo_path.join("claim.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
  variables:
    baseVar: original-value
    featureVar: added-by-feature
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "add new var"]);

    // 3. Simulate GitHub PR, create merge branch from feature, merge main into it
    git(&["checkout", "-b", "gh/merge/branch"]);
    git(&["merge", "main"]);

    // Main does NOT move forward, branch is properly rebased

    // 4. Checkout merge branch and run diff
    git(&["checkout", "gh/merge/branch"]);
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo_path).unwrap();

    let result = get_diff("main", "HEAD");

    std::env::set_current_dir(original_dir).unwrap();

    // Should PASS, branch is rebased (main hasn't moved)
    let processed = result.expect("get_diff should succeed - branch is rebased");

    // Verify active files
    assert_eq!(
        processed.active_files.len(),
        1,
        "Should have 1 active file (modified). Got: {:?}",
        processed.active_files
    );
    assert_eq!(
        processed.active_files[0].path, "claim.yaml",
        "Should be claim.yaml"
    );
    assert!(
        processed.active_files[0].content.contains("featureVar:"),
        "Should have the feature variable"
    );

    // Verify deleted files (before state of modified file)
    assert_eq!(
        processed.deleted_files.len(),
        1,
        "Should have 1 deleted file (before state). Got: {:?}",
        processed.deleted_files
    );
    assert_eq!(
        processed.deleted_files[0].path, "claim.yaml",
        "Should be claim.yaml"
    );
    assert!(
        !processed.deleted_files[0].content.contains("featureVar:"),
        "Before state should NOT have the feature variable"
    );
}

//1. main adds claim.yml
//2. feature branch makes changes to claim.yml and adds file
//3. main makes non conflicting change to claim.yml
#[test]
#[serial_test::serial]
fn rebase_check_fail() {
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

    // 1 add base file
    std::fs::write(
        repo_path.join("claim.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
  variables:
    baseVar: original-value
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

    // 2 feature branch checkout file and make change
    git(&["checkout", "-b", "feature-branch"]);
    std::fs::write(
        repo_path.join("claim.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
  variables:
    baseVar: original-value
    featureVar: added-by-feature
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "add new var"]);

    // simulate Github PR
    // checkout new branch from feature branch, merge main into that branch using rebase with fast forward
    git(&["checkout", "-b", "gh/merge/branch"]);
    git(&["rebase", "main"]);

    //3 main makes non conflicting change
    git(&["checkout", "main"]);
    std::fs::write(
        repo_path.join("claim.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
  variables:
    baseVar: new-main-value
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "update baseVar"]);

    git(&["checkout", "gh/merge/branch"]);
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo_path).unwrap();
    let result = get_diff("main", "HEAD");

    std::env::set_current_dir(original_dir).unwrap();

    // Should FAIL, branch needs rebasing
    assert!(
        result.is_err(),
        "get_diff should fail because branch needs rebasing. Got: {:?}",
        result
    );

    let error = result.unwrap_err();
    assert!(
        error.contains("file has been modified on the default branch"),
        "Error should mention rebase required. Got: {}",
        error
    );
}

/// Test: Feature branch adds NEW file only, main moves forward with changes to different file.
/// Should PASS
/// Added files are independent, main can't have modified a file that didn't exist.
#[test]
#[serial_test::serial]
fn test_added_file_only_main_moves_forward_passes() {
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

    // 1. Initial commit on main with existing file
    std::fs::write(
        repo_path.join("existing.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: existing
spec:
  region: us-east-1
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

    // 2. Feature branch adds a NEW file (doesn't touch existing.yaml)
    git(&["checkout", "-b", "feature-branch"]);
    std::fs::write(
        repo_path.join("new-feature.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: new-feature
spec:
  region: us-west-2
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Add new feature file"]);

    // 3. Simulate GitHub PR
    git(&["checkout", "-b", "gh/merge/branch"]);
    git(&["merge", "main"]);

    // 4. Main moves forward, modifies a DIFFERENT file than feature touched
    git(&["checkout", "main"]);
    std::fs::write(
        repo_path.join("existing.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: existing
spec:
  region: us-east-1
  variables:
    mainVar: added-by-main
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Main moves forward"]);

    // 5. Run diff
    git(&["checkout", "gh/merge/branch"]);
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo_path).unwrap();

    let result = get_diff("main", "HEAD");

    std::env::set_current_dir(original_dir).unwrap();

    // Feature branch only added a new file, main changes to other files don't affect our plan
    let processed = result.expect("get_diff should succeed - added files are independent");

    assert_eq!(processed.active_files.len(), 1, "Should have 1 active file");
    assert_eq!(processed.active_files[0].path, "new-feature.yaml");
    assert_eq!(
        processed.deleted_files.len(),
        0,
        "Should have no deleted files"
    );
}

/// Test: Renaming a file with a small content change (metadata name) triggers git rename status.
/// The diff should still detect both the old file (deleted) and new file (added).
#[test]
#[serial_test::serial]
fn test_rename_status_diff() {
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

/// Test: Feature branch deletes a file, main modifies the SAME file.
/// Should FAIL, the "before" state differs between double-dot and triple-dot.
#[test]
#[serial_test::serial]
fn test_deleted_file_main_modifies_same_file_fails() {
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

    // 1. Initial commit on main
    std::fs::write(
        repo_path.join("to-delete.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: to-delete
spec:
  region: us-east-1
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

    // 2. Feature branch DELETES the file
    git(&["checkout", "-b", "feature-branch"]);
    std::fs::remove_file(repo_path.join("to-delete.yaml")).unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Delete file"]);

    // 3. Simulate GitHub PR
    git(&["checkout", "-b", "gh/merge/branch"]);
    git(&["merge", "main"]);

    // 4. Main moves forward, modifies the SAME file that feature deleted
    git(&["checkout", "main"]);
    std::fs::write(
        repo_path.join("to-delete.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: to-delete
spec:
  region: us-east-1
  variables:
    mainVar: main-modified-this
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Main modifies same file"]);

    // 5. Run diff
    git(&["checkout", "gh/merge/branch"]);
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo_path).unwrap();

    let result = get_diff("main", "HEAD");

    std::env::set_current_dir(original_dir).unwrap();

    // Should FAIL, deleted file's "before" state differs
    assert!(
        result.is_err(),
        "get_diff should fail - deleted file's before state differs. Got: {:?}",
        result
    );

    let error = result.unwrap_err();
    assert!(
        error.contains("file has been modified on the default branch"),
        "Error should mention rebase required. Got: {}",
        error
    );
}

/// Test: Feature branch adds new file AND modifies existing, main moves forward.
/// Should FAIL, the modified file's before state differs.
#[test]
#[serial_test::serial]
fn test_added_and_modified_main_moves_forward_fails() {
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

    // 1. Initial commit on main
    std::fs::write(
        repo_path.join("shared.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

    // 2. Feature branch adds NEW file AND modifies existing
    git(&["checkout", "-b", "feature-branch"]);
    std::fs::write(
        repo_path.join("new-feature.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: new-feature
spec:
  region: us-west-2
"#,
    )
    .unwrap();
    std::fs::write(
        repo_path.join("shared.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
  variables:
    featureVar: added-by-feature
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&[
        "commit",
        "--no-gpg-sign",
        "-m",
        "Add new file and modify shared",
    ]);

    // 3. Simulate GitHub PR
    git(&["checkout", "-b", "gh/merge/branch"]);
    git(&["merge", "main"]);

    // 4. Main moves forward, modifies the SAME shared file
    git(&["checkout", "main"]);
    std::fs::write(
        repo_path.join("shared.yaml"),
        r#"apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: shared
spec:
  region: us-east-1
  variables:
    mainVar: added-by-main
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Main modifies shared"]);

    // 5. Run diff
    git(&["checkout", "gh/merge/branch"]);
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo_path).unwrap();

    let result = get_diff("main", "HEAD");

    std::env::set_current_dir(original_dir).unwrap();

    // Should FAIL, modified file's before state differs
    assert!(
        result.is_err(),
        "get_diff should fail - modified file needs rebase. Got: {:?}",
        result
    );

    let error = result.unwrap_err();
    assert!(
        error.contains("file has been modified on the default branch."),
        "Error should mention rebase required. Got: {}",
        error
    );
}
