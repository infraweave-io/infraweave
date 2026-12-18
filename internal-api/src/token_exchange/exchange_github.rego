package infraweave.exchange

import rego.v1

# GitHub Actions OIDC -> InfraWeave M2M token exchange.
#
# A workflow run may exchange its GitHub OIDC token when:
#   * the token comes from GitHub Actions (the API has already verified the
#     signature, `iss`, `aud` and expiry before this policy runs),
#   * the repository belongs to the pinned organization (by numeric id),
#   * the repository id has an entry in `grants`,
#   * the job runs a pinned shared (reusable) workflow, and
#   * the run is not a `pull_request_target` event (which runs with the base
#     repository's secrets on untrusted pull request code).
#
# Scopes depend on where the job runs:
#   * trusted runs (the exact `trusted_ref`, from a `trusted_events` event, and
#     in `trusted_environment` when that is set) get the read scopes, plan,
#     apply, reapply, destroy, and publish:<kind> for each kind the grant may
#     publish;
#   * everything else (other branches, tags, pull request refs, a
#     workflow_dispatch on another branch, ...) gets read, plan, logs and
#     changes.
# The API enforces the scopes per route, one scope each, and its access policy
# limits plan/apply/reapply/destroy to the deployments in the deploy grants.
#
# The ref is also passed through as `infraweave:ref`, so the publish policy
# (m2m_bridge_raw.rego) can restrict non-main refs to the `dev` track if
# publish is ever granted to them.
#
# Expected input shape:
#
# {
#   "issuer": "https://token.actions.githubusercontent.com",
#   "claims": {
#     "repository": "example-org/tf-module-aa",
#     "repository_id": "100000001",
#     "repository_owner": "example-org",
#     "repository_owner_id": "10000000",
#     "ref": "refs/heads/main",
#     "event_name": "push",
#     "job_workflow_ref": "example-org/infraweave-workflows/.github/workflows/publish.yml@refs/heads/main",
#     ...
#   },
#   "requested_scopes": ["iw/publish", "iw/read"]
# }

default allow := false

github_issuer := "https://token.actions.githubusercontent.com"

# Replace with your GitHub organization's numeric id
# (`gh api orgs/<org> --jq .id`). Ids survive renames; names do not.
org_id := "10000000"

# Only these reusable workflows may request tokens. Keep the trailing slash so
# a repository named e.g. `infraweave-workflows-evil` does not match.
shared_workflows_prefix := "example-org/infraweave-workflows/.github/workflows/"

trusted_ref := "refs/heads/main"

# Events whose code and inputs come from `trusted_ref` itself. Other events can
# also run on the default branch (`issue_comment`, `workflow_run`,
# `pull_request_review`, ...) while acting on input from people who cannot push
# to it, so they only get the untrusted scopes. `pull_request_target` is denied
# outright below.
trusted_events := {"push", "workflow_dispatch", "schedule"}

# Optionally also require the job to run in this GitHub environment (`environment:`
# on the job), protected with required reviewers and a deployment branch rule for
# `trusted_ref`. "" disables the check.
trusted_environment := ""

# Plus a publish scope for each kind the repository's grant may publish (see
# `publish_scopes`). Which deployments it may change is in its deploy grants;
# the API's access policy checks those per request.
trusted_ref_scopes := {
	"iw/read",
	"iw/graph",
	"iw/logs",
	"iw/changes",
	"iw/cost",
	"iw/plan",
	"iw/apply",
	"iw/reapply",
	"iw/destroy",
}

# Read and plan only, plus reading the plan's own logs and changes. Adding a
# publish scope here would let any branch publish; the publish policy limits
# non-main refs to the `dev` track, but a branch could then plan against a
# dev-track module it published itself, and a Terraform plan runs that
# module's providers and data sources.
untrusted_ref_scopes := {"iw/read", "iw/plan", "iw/logs", "iw/changes"}

publish_kinds := {"module", "stack", "provider", "policy"}

publish_scopes contains concat("", ["iw/", kind, ":publish"]) if {
	some kind in publish_kinds
	count(object.get(grant, kind, [])) > 0
}

# Per-repository grants, keyed by `repository_id` (a string in GitHub's
# claims). Meant to be generated from data by Terraform. `principal_hint` is
# for humans reading the policy; the issued principal is taken from the
# token's `repository` claim.
# `module`, `stack`, `provider`, `policy`: what it may publish. `deploy`: the
# modules and stacks whose deployments it may plan, apply, reapply and destroy.
grants := {"100000001": {
	"principal_hint": "example-org/tf-module-aa",
	"module": ["module_aa"],
	"stack": ["stack_aa"],
	"deploy": {"stack": ["stack_aa"]},
	"projects": ["111111111111"],
}}

grant := grants[input.claims.repository_id]

allow if {
	input.issuer == github_issuer
	input.claims.repository_owner_id == org_id
	grant
	startswith(input.claims.job_workflow_ref, shared_workflows_prefix)
	object.get(input.claims, "event_name", "") != "pull_request_target"
	count(object.get(grant, "projects", [])) > 0
}

environment_trusted if trusted_environment == ""

environment_trusted if {
	trusted_environment != ""
	object.get(input.claims, "environment", "") == trusted_environment
}

trusted if {
	input.claims.ref == trusted_ref
	object.get(input.claims, "event_name", "") in trusted_events
	environment_trusted
}

scopes := trusted_ref_scopes | publish_scopes if trusted

scopes := untrusted_ref_scopes if not trusted

claims := {
	"infraweave:principal": concat("", ["github:", input.claims.repository]),
	"infraweave:grants": {
		"module": object.get(grant, "module", []),
		"stack": object.get(grant, "stack", []),
		"provider": object.get(grant, "provider", []),
		"policy": object.get(grant, "policy", []),
		"deploy": {
			"module": object.get(object.get(grant, "deploy", {}), "module", []),
			"stack": object.get(object.get(grant, "deploy", {}), "stack", []),
		},
	},
	"infraweave:ref": input.claims.ref,
	"infraweave:workflow_ref": input.claims.job_workflow_ref,
	"custom:allowed_projects": concat(",", grant.projects),
}
