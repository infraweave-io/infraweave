package infraweave.access

import rego.v1

# Which project scopes a caller holds in each InfraWeave project (AWS account),
# and whether one request may go ahead.
#
# The API asks it for sensitive requests only: the sensitive reads (graph,
# logs, changes, cost) and plan, apply, reapply, destroy. Plain reads need
# nothing but the account in the token's claim; `iw/read` is listed
# here so this policy and /auth/access describe the full picture, but
# removing it does not revoke reads.
#
# People: the scopes of all their Identity Center permission sets in that
# account (written by the sign-in trigger), combined. A permission set that is
# not listed below gives `default_scopes`. Plan, apply, reapply and destroy
# also need a sign-in within `sign_in_max_age_seconds`.
#
# CI tokens from the token bridge: the accounts in the token's project claim,
# each with the project scopes the token carries. Plan, apply, reapply and
# destroy also need the deployment's module or stack in the token's deploy
# grants (`infraweave:grants`.deploy).
#
# `projects` maps account id -> scopes. `allow` decides one request: the scope
# the route needs (`input.scope`) must be among the account's scopes, and
# nothing in `deny_reasons` may apply.

read_scopes := {
	"iw/read",
	"iw/graph",
	"iw/logs",
	"iw/changes",
	"iw/cost",
}

deployment_scopes := {
	"iw/plan",
	"iw/apply",
	"iw/reapply",
	"iw/destroy",
}

project_scopes := read_scopes | deployment_scopes

permission_set_scopes := {
	"ReadOnlyAccess": {"iw/read"},
	"DeveloperAccess": read_scopes | {"iw/plan"},
	"PowerUserAccess": project_scopes,
}

default_scopes := {"iw/read"}

sign_in_max_age_seconds := 3600

set_scopes(name) := permission_set_scopes[name]

set_scopes(name) := default_scopes if not permission_set_scopes[name]

projects[project] := scopes if {
	input.caller == "human"
	some project, sets in input.permission_sets
	count(sets) > 0
	scopes := union({set_scopes(s) | some s in sets})
}

ci_scopes := {s | some s in input.scopes; s in project_scopes}

projects[project] := ci_scopes if {
	input.caller == "ci"
	some project in input.claim_projects
}

# The bridge passes the grants as a JSON string claim; accept an object too.
grants := json.unmarshal(input.claims["infraweave:grants"]) if {
	is_string(input.claims["infraweave:grants"])
} else := input.claims["infraweave:grants"]

deploy_granted if {
	input.request.name in grants.deploy[input.request.kind]
}

recent_sign_in if {
	input.now - input.claims.auth_time <= sign_in_max_age_seconds
}

deny_reasons contains "sign_in_age" if {
	input.caller == "human"
	input.scope in deployment_scopes
	not recent_sign_in
}

deny_reasons contains "not_granted" if {
	input.caller == "ci"
	input.scope in deployment_scopes
	not deploy_granted
}

# Automatic drift remediation reapplies the deployment later, without anyone
# acting, so turning it on also needs reapply in the account.
deny_reasons contains "auto_remediate" if {
	input.request.action == "apply"
	input.request.auto_remediate == true
	not "iw/reapply" in projects[input.project]
}

default allow := false

allow if {
	input.scope in projects[input.project]
	count(deny_reasons) == 0
}
