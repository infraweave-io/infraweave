use super::gitops::{
    check_incorrect_claims, check_iw_claim_parts, check_unique_keys, get_yaml_files,
    validate_claims,
};
use gitops::{get_diff, group_files_by_manifest};
use serial_test::serial;
use std::collections::HashSet;

macro_rules! with_populated_git_repo {
    ($test_name:ident, |$repo_path:ident, $git:ident|, $body:expr) => {
        #[test]
        fn $test_name() {
            // Setup folder structure
            let temp_dir = tempfile::tempdir().unwrap();
            let $repo_path = temp_dir.path();

            // Helper to run git commands
            let $git = |args: &[&str]| {
                std::process::Command::new("git")
                    .args(args)
                    .current_dir($repo_path)
                    .output()
                    .expect("git command failed")
            };

            // Init repository
            $git(&["init", "-b", "main"]);
            $git(&["config", "user.email", "test@test.com"]);
            $git(&["config", "user.name", "Test"]);

            // Create test files
            std::fs::write(
                $repo_path.join("claim.yaml"),
                r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 1.0.0
  name: test-bucket-deployment
  variables:
    bucketName: my-test-bucket-12345
    tags:
      Environment: test
      Team: platform
"#,
            )
            .unwrap();
            std::fs::write(
                $repo_path.join("non-claim.yaml"),
                r#"
apiVersion: helm.toolkit.fluxcd.io/v2beta1
kind: HelmRelease
metadata:
  name: podinfo
  namespace: default
spec:
  interval: 5m
  chart:
    spec:
      chart: podinfo
      version: 6.1.0
      sourceRef:
        kind: HelmRepository
        name: podinfo
  values:
    replicaCount: 2
    ingress:
      enabled: true
"#,
            )
            .unwrap();
            std::fs::write(
                $repo_path.join("README.md"),
                r#"# Blorpity Schnorgle Wompus

Flibbertigibbet zorpnax quuxle mnemonic bazinga. Wibble wobble timey wimey stuff.

## Gromplestiltskin

Lorem flibberdygibbet: `snargleborf --wumpus=true`

* Zazzlepants mcgee
* Flumguzzler 9000
* Bippity boppity boo

```
./run-the-thing --with-sprinkles
```

Skibidi bop mm dada, the end.
"#,
            )
            .unwrap();

            // Stage and commit
            $git(&["add", "."]);
            $git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

            // Suppress unused variable warning if body doesn't use git
            let _ = &$git;

            $body
        }
    };
}

// Variant for tests that change the current directory (must run serially)
macro_rules! with_populated_git_repo_serial {
    ($test_name:ident, |$repo_path:ident, $git:ident|, $body:expr) => {
        #[test]
        #[serial]
        fn $test_name() {
            // Setup folder structure
            let temp_dir = tempfile::tempdir().unwrap();
            let $repo_path = temp_dir.path();

            // Helper to run git commands
            let $git = |args: &[&str]| {
                std::process::Command::new("git")
                    .args(args)
                    .current_dir($repo_path)
                    .output()
                    .expect("git command failed")
            };

            // Init repository
            $git(&["init", "-b", "main"]);
            $git(&["config", "user.email", "test@test.com"]);
            $git(&["config", "user.name", "Test"]);

            // Create test files
            std::fs::write(
                $repo_path.join("claim.yaml"),
                r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 1.0.0
  name: test-bucket-deployment
  variables:
    bucketName: my-test-bucket-12345
    tags:
      Environment: test
      Team: platform
"#,
            )
            .unwrap();
            std::fs::write(
                $repo_path.join("non-claim.yaml"),
                r#"
apiVersion: helm.toolkit.fluxcd.io/v2beta1
kind: HelmRelease
metadata:
  name: podinfo
  namespace: default
spec:
  interval: 5m
  chart:
    spec:
      chart: podinfo
      version: 6.1.0
      sourceRef:
        kind: HelmRepository
        name: podinfo
  values:
    replicaCount: 2
    ingress:
      enabled: true
"#,
            )
            .unwrap();
            std::fs::write(
                $repo_path.join("README.md"),
                r#"# Blorpity Schnorgle Wompus

Flibbertigibbet zorpnax quuxle mnemonic bazinga. Wibble wobble timey wimey stuff.

## Gromplestiltskin

Lorem flibberdygibbet: `snargleborf --wumpus=true`

* Zazzlepants mcgee
* Flumguzzler 9000
* Bippity boppity boo

```
./run-the-thing --with-sprinkles
```

Skibidi bop mm dada, the end.
"#,
            )
            .unwrap();

            // Stage and commit
            $git(&["add", "."]);
            $git(&["commit", "--no-gpg-sign", "-m", "Initial commit"]);

            // Suppress unused variable warning if body doesn't use git
            let _ = &$git;

            $body
        }
    };
}

with_populated_git_repo!(test_yaml_files_ok, |repo_path, git|, {
    let yaml_paths = get_yaml_files(Some(repo_path)).unwrap();
    assert!(check_unique_keys(yaml_paths, Some(repo_path)).is_ok());
});

// Test: Changing metadata.name in a copied file should not destroy the original.
// Scenario: claim.yaml has test-bucket, user copies to claim-copy.yaml (duplicate),
// then fixes by changing claim-copy.yaml to test-bucket2. The system should only
// apply test-bucket2, NOT destroy test-bucket (which still exists in claim.yaml).
with_populated_git_repo_serial!(test_metadata_name_change_no_destroy, |repo_path, git|, {
    // Commit 2: Copy claim file (creates duplicate metadata name)
    std::fs::write(
        repo_path.join("claim-copy.yaml"),
        r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 1.0.0
  name: test-bucket-deployment
  variables:
    bucketName: my-test-bucket-12345
    tags:
      Environment: test
      Team: platform
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Copy claim (duplicate)"]);

    // Commit 3: Fix duplicate by changing metadata name
    std::fs::write(
        repo_path.join("claim-copy.yaml"),
        r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket2
spec:
  region: eu-west-1
  moduleVersion: 1.0.0
  name: test-bucket-deployment
  variables:
    bucketName: my-test-bucket-12345
    tags:
      Environment: test
      Team: platform
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Fix duplicate"]);

    std::env::set_current_dir(repo_path).unwrap();

    // Get diff and existing manifests
    let processed = get_diff("HEAD~1", "HEAD").unwrap();
    let (existing_keys, _claim_errors) = validate_claims().unwrap();
    let groups = group_files_by_manifest(processed, existing_keys);

    // Should only have one group: apply test-bucket2
    assert_eq!(groups.len(), 1, "Expected exactly 1 group");
    assert_eq!(groups[0].key.name, "test-bucket2");
    assert!(groups[0].active.is_some(), "Expected active (apply) action");
    assert!(groups[0].deleted.is_none(), "Should NOT destroy test-bucket");
});

with_populated_git_repo!(test_duplicate_claim_err, |repo_path, git|, {
    std::fs::write(
        repo_path.join("claim2.yaml"),
        r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 1.0.0
  name: test-bucket-deployment
  variables:
    bucketName: my-test-bucket-12345
    tags:
      Environment: test
      Team: platform
"#,
    )
    .unwrap();

    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Second commit"]);

    let yaml_paths = get_yaml_files(Some(repo_path)).unwrap();
    let claim_error_map = check_unique_keys(yaml_paths, Some(repo_path)).unwrap();

    // Should have errors for the duplicate claim
    let total_errors: usize = claim_error_map.values().map(|v| v.len()).sum();
    assert!(total_errors > 0, "Expected at least one duplicate error");
    let has_duplicate_error = claim_error_map.values().any(|errors| {
        errors.iter().any(|e| e.to_string().contains("Non unique claim detected"))
    });
    assert!(has_duplicate_error, "Expected 'Non unique claim detected' error");
});

// Test: Error files not in diff should still appear in output
// Scenario: claim.yaml exists, we add claim2.yaml with same key (duplicate).
// Only claim2.yaml is in the diff, but claim.yaml also has an error.
// Both should appear in the JSON output with errors.
with_populated_git_repo_serial!(test_error_files_not_in_diff_still_output, |repo_path, git|, {
    // Add a duplicate claim in a new commit
    std::fs::write(
        repo_path.join("claim2.yaml"),
        r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 1.0.0
  name: test-bucket-deployment
  variables:
    bucketName: duplicate-bucket
"#,
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Add duplicate claim"]);

    std::env::set_current_dir(repo_path).unwrap();

    // Get diff between HEAD~1 and HEAD (only claim2.yaml changed)
    let processed = get_diff("HEAD~1", "HEAD").unwrap();
    let (existing_keys, claim_errors) = validate_claims().unwrap();
    let groups = group_files_by_manifest(processed, existing_keys.clone());

    // Build output the same way handle_diff does
    let mut json_output: Vec<serde_json::Value> = groups
        .iter()
        .map(|group| {
            let file_path = group
                .active
                .as_ref()
                .or(group.deleted.as_ref())
                .or(group.renamed.as_ref())
                .map(|(f, _)| f.path.clone())
                .unwrap_or_default();

            let errors: Vec<String> = claim_errors
                .get(&file_path)
                .map(|errs| errs.iter().map(|e| e.to_string()).collect())
                .unwrap_or_default();

            serde_json::json!({
                "path": file_path,
                "errors": errors
            })
        })
        .collect();

    // Collect paths already in output
    let output_paths: HashSet<String> = json_output
        .iter()
        .filter_map(|j| j.get("path").and_then(|p| p.as_str()).map(|s| s.to_string()))
        .collect();

    // Add entries for error files not already in output
    for (path, errors) in &claim_errors {
        if errors.is_empty() || output_paths.contains(path) {
            continue;
        }
        json_output.push(serde_json::json!({
            "path": path,
            "errors": errors.iter().map(|e| e.to_string()).collect::<Vec<_>>()
        }));
    }

    // Both claim.yaml and claim2.yaml should be in output with errors
    let paths_with_errors: Vec<&str> = json_output
        .iter()
        .filter(|j| {
            j.get("errors")
                .and_then(|e| e.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false)
        })
        .filter_map(|j| j.get("path").and_then(|p| p.as_str()))
        .collect();

    assert!(
        paths_with_errors.contains(&"claim.yaml"),
        "claim.yaml should be in output with errors, got: {:?}",
        paths_with_errors
    );
    assert!(
        paths_with_errors.contains(&"claim2.yaml"),
        "claim2.yaml should be in output with errors, got: {:?}",
        paths_with_errors
    );
});

#[test]
fn test_check_iw_claim_parts_valid() {
    let content = r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 0.1.0
  name: simple-bucket
  variables:
    bucketName: my-bucket
"#;
    assert!(check_iw_claim_parts(content).is_ok());
}

#[test]
fn test_check_iw_claim_parts_missing_kind() {
    let content = r#"
apiVersion: infraweave.io/v1
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 0.1.0
  name: simple-bucket
  variables:
    bucketName: my-bucket
"#;
    let err = check_iw_claim_parts(content).unwrap_err();
    assert!(err.to_string().contains("missing field `kind`"), "{}", err);
}

#[test]
fn test_check_iw_claim_parts_missing_metadata_name() {
    let content = r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  labels: {}
spec:
  region: eu-west-1
  moduleVersion: 0.1.0
  name: simple-bucket
  variables:
    bucketName: my-bucket
"#;
    let err = check_iw_claim_parts(content).unwrap_err();
    assert!(err.to_string().contains("missing field `name`"), "{}", err);
}

#[test]
fn test_check_iw_claim_parts_missing_spec() {
    let content = r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
"#;
    let err = check_iw_claim_parts(content).unwrap_err();
    assert!(err.to_string().contains("missing field `spec`"), "{}", err);
}

#[test]
fn test_check_iw_claim_parts_missing_both_versions() {
    let content = r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  name: simple-bucket
  variables:
    bucketName: my-bucket
"#;
    let err = check_iw_claim_parts(content).unwrap_err();
    assert!(
        err.to_string()
            .contains("Missing both stackVersion and moduleVersion"),
        "{}",
        err
    );
}

#[test]
fn test_check_iw_claim_parts_missing_spec_name_ok() {
    let content = r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 0.1.0
  variables:
    bucketName: my-bucket
"#;
    // spec.name is Option<String> in DeploymentSpec
    assert!(check_iw_claim_parts(content).is_ok());
}

#[test]
fn test_check_iw_claim_parts_missing_variables() {
    let content = r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 0.1.0
  name: simple-bucket
"#;
    let err = check_iw_claim_parts(content).unwrap_err();
    assert!(
        err.to_string().contains("missing field `variables`"),
        "{}",
        err
    );
}

with_populated_git_repo!(test_check_incorrect_claims_ok, |repo_path, git|, {
    let yaml_paths = get_yaml_files(Some(repo_path)).unwrap();
    let mut claim_error_map = check_unique_keys(yaml_paths, Some(repo_path)).unwrap();
    check_incorrect_claims(&mut claim_error_map, Some(repo_path)).unwrap();
    // No errors should be added for valid claims
    let total_errors: usize = claim_error_map.values().map(|v| v.len()).sum();
    assert_eq!(total_errors, 0, "Expected no errors for valid claims");
});

with_populated_git_repo!(test_check_incorrect_claims_missing_field, |repo_path, git|, {
    std::fs::write(
        repo_path.join("bad-claim.yaml"),
        r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket-bad
spec:
  region: eu-west-1
  variables:
    bucketName: my-bucket
"#,
    )
    .unwrap();

    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Add bad claim"]);

    let yaml_paths = get_yaml_files(Some(repo_path)).unwrap();
    let mut claim_error_map = check_unique_keys(yaml_paths, Some(repo_path)).unwrap();
    check_incorrect_claims(&mut claim_error_map, Some(repo_path)).unwrap();

    // Should have errors for bad-claim.yaml
    let bad_claim_errors = claim_error_map.get("bad-claim.yaml");
    assert!(bad_claim_errors.is_some(), "Expected errors for bad-claim.yaml");
    let errors = bad_claim_errors.unwrap();
    assert!(!errors.is_empty(), "Expected at least one error");
    let err_str = errors[0].to_string();
    assert!(err_str.contains("Incorrect claim found"), "{}", err_str);
    assert!(err_str.contains("bad-claim.yaml"), "{}", err_str);
});

#[test]
fn test_check_iw_claim_parts_duplicate_module_version_rejected() {
    let content = r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: eu-west-1
  moduleVersion: 0.1.0
  moduleVersion: 0.2.0
  name: simple-bucket
  variables:
    bucketName: my-bucket
"#;
    // DeploymentManifest deserialization rejects duplicate keys
    assert!(check_iw_claim_parts(content).is_err());
}

with_populated_git_repo!(test_same_name_different_region_ok, |repo_path, git|, {
    // Create a second claim with same name but different region - should be allowed
    std::fs::write(
        repo_path.join("claim2.yaml"),
        r#"
apiVersion: infraweave.io/v1
kind: S3Bucket
metadata:
  name: test-bucket
spec:
  region: us-east-1
  moduleVersion: 1.0.0
  name: test-bucket-deployment
  variables:
    bucketName: my-test-bucket-12345
    tags:
      Environment: test
      Team: platform
"#,
    )
    .unwrap();

    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "Second commit"]);

    let yaml_paths = get_yaml_files(Some(repo_path)).unwrap();
    assert!(check_unique_keys(yaml_paths, Some(repo_path)).is_ok());
});
