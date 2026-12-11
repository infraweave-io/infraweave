use crate::Tool;

mod archive_diff;
mod catalog;
mod changes;
mod common;
mod deployments;
mod fleet;
mod jobs;
mod modules;
mod projects;
mod source;
mod stacks;
mod topology;

/// The full curated tool registry used by both the chat backend and the MCP
/// server. Add new tools here as they're implemented.
pub fn registry() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(modules::ListModules),
        Box::new(modules::DescribeModule),
        Box::new(modules::DiffModuleVersions),
        Box::new(stacks::ListStacks),
        Box::new(stacks::DescribeStack),
        Box::new(stacks::DiffStackVersions),
        Box::new(deployments::ListDeployments),
        Box::new(deployments::DebugDeployment),
        Box::new(projects::ListProjects),
        Box::new(jobs::GetDeploymentLogs),
        Box::new(jobs::GetJobStatus),
        Box::new(changes::ListChangeRecords),
        Box::new(changes::DescribeChangeRecord),
        Box::new(topology::GetDeploymentHistory),
        Box::new(topology::GetDeploymentGraph),
        Box::new(catalog::ListPolicies),
        Box::new(catalog::DescribePolicy),
        Box::new(catalog::ListProviders),
        Box::new(fleet::FindDeployments),
        Box::new(fleet::FindModuleUsage),
        Box::new(source::ReadModuleFile),
    ]
}

#[cfg(test)]
mod tests {
    use super::registry;

    /// Prompt caching is a prefix match over `tools -> system -> messages`.
    /// Reordering the registry silently destroys the cache hit rate, so the
    /// order is part of the contract.
    #[test]
    fn registry_order_is_stable() {
        let names: Vec<&str> = registry().iter().map(|t| t.def().name).collect();
        assert_eq!(
            names,
            vec![
                "list_modules",
                "describe_module",
                "diff_module_versions",
                "list_stacks",
                "describe_stack",
                "diff_stack_versions",
                "list_deployments",
                "debug_deployment",
                "list_projects",
                "get_deployment_logs",
                "get_job_status",
                "list_change_records",
                "describe_change_record",
                "get_deployment_history",
                "get_deployment_graph",
                "list_policies",
                "describe_policy",
                "list_providers",
                "find_deployments",
                "find_module_usage",
                "read_module_file",
            ]
        );
    }
}
