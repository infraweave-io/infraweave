//! What InfraWeave's real IAM roles and policies allow, checked against the
//! Terraform in `terraform/aws` installed into floci with IAM enforcement on
//! (see `crate::harness`).
//!
//! Each test follows the internal-api Lambda's own credential chain: its role,
//! then the session-tagged central roles it assumes per request, then the roles
//! those chain into in a workload account. Workload accounts A and B stand in
//! for two tenants; nothing A's credentials reach may touch B's data.

#[cfg(test)]
mod iam_tests {
    use crate::harness::{aws_harness, session_credentials, AwsHarness};
    use aws_config::SdkConfig;
    use aws_sdk_sts::error::ProvideErrorMetadata;
    use integration_tests::scaffold::is_azure;

    const WORKLOAD_ROLE: &str = "infraweave-dev-workload-assume-role-api";

    /// The harness installs AWS infrastructure only; nothing to check on Azure.
    fn skip() -> bool {
        if is_azure() {
            println!("Skipping: the IAM harness covers the AWS install only");
            return true;
        }
        false
    }

    /// Fails unless `result` is an authorization failure, so a request that
    /// errors for any other reason can't pass as denied.
    fn expect_denied<T, E: ProvideErrorMetadata + std::fmt::Debug>(
        what: &str,
        result: Result<T, E>,
    ) {
        match result {
            Ok(_) => panic!("{what}: expected access denied, but it was allowed"),
            Err(e) => {
                let code = e.code().unwrap_or_default();
                assert!(
                    matches!(code, "AccessDenied" | "AccessDeniedException"),
                    "{what}: expected access denied, got {code:?}: {e:?}"
                );
            }
        }
    }

    fn expect_allowed<T, E: std::fmt::Debug>(what: &str, result: Result<T, E>) -> T {
        result.unwrap_or_else(|e| panic!("{what}: expected it to be allowed, got {e:?}"))
    }

    type AssumeRoleError =
        aws_sdk_sts::error::SdkError<aws_sdk_sts::operation::assume_role::AssumeRoleError>;

    // The SDK's own error, kept whole so expect_denied can read its code.
    #[allow(clippy::result_large_err)]
    async fn assume(
        harness: &AwsHarness,
        from: &SdkConfig,
        role_arn: &str,
        session_name: &str,
        tags: &[(&str, &str)],
    ) -> Result<SdkConfig, AssumeRoleError> {
        let mut request = aws_sdk_sts::Client::new(from)
            .assume_role()
            .role_arn(role_arn)
            .role_session_name(session_name);
        for (key, value) in tags {
            request = request.tags(
                aws_sdk_sts::types::Tag::builder()
                    .key(*key)
                    .value(*value)
                    .build()
                    .unwrap(),
            );
        }
        let response = request.send().await?;
        Ok(harness.config(session_credentials(response.credentials())))
    }

    #[tokio::test]
    async fn test_workload_session_requires_a_member_account_tag() {
        if skip() {
            return;
        }
        let harness = aws_harness().await;
        let api = harness.api_role_config().await;
        let role = harness.role_arn(&harness.central_account_id, WORKLOAD_ROLE);

        expect_denied(
            "no WorkloadAccount tag",
            assume(&harness, &api, &role, "infraweave-workload", &[]).await,
        );
        expect_denied(
            "WorkloadAccount of an account outside the Organization",
            assume(
                &harness,
                &api,
                &role,
                "infraweave-workload",
                &[("WorkloadAccount", "999999999999")],
            )
            .await,
        );
        expect_denied(
            "an extra session tag",
            assume(
                &harness,
                &api,
                &role,
                "infraweave-workload",
                &[("WorkloadAccount", &harness.workload_a), ("Extra", "1")],
            )
            .await,
        );
        expect_allowed(
            "WorkloadAccount of a member account",
            assume(
                &harness,
                &api,
                &role,
                "infraweave-workload",
                &[("WorkloadAccount", &harness.workload_a)],
            )
            .await,
        );
    }
}
