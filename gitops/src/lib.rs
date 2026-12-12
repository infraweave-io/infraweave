mod defs;
pub mod diff;
#[cfg(test)]
mod diff_test;
pub mod git_utils;
#[cfg(feature = "aws")]
mod github;
mod gitops;
mod project;
#[cfg(feature = "aws")]
mod secret;

pub use defs::{FileChange, GroupKey, ProcessedFiles};
pub use diff::get_diff;
pub use git_utils::{get_changed_files, get_file_content};
#[cfg(feature = "aws")]
pub use github::{
    get_new_packages, handle_check_run_event, handle_package_publish_event,
    handle_process_push_event, handle_validate_github_event, poll_and_process_new_packages,
    post_check_run_from_payload,
};
pub use gitops::group_files_by_manifest;
pub use project::get_project_id_for_repository_path;

#[cfg(feature = "aws")]
pub use secret::get_securestring_aws;
