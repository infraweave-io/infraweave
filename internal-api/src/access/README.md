# Project access

Tokens say who the caller is and which scopes they asked for. This module
decides which of those the caller may use in a project (AWS account). Every
action has its own scope:

| Action | Route | Scope |
|---|---|---|
| read | other project `GET`s, token-scoped lists | `iw/read` |
| sensitive read | deployment and change-record graphs | `iw/graph` |
| sensitive read | job logs | `iw/logs` |
| sensitive read | change records, plan details | `iw/changes` |
| sensitive read | cost routes | `iw/cost` |
| plan | `POST /api/v1/plan` | `iw/plan` |
| apply | `POST /api/v1/apply` | `iw/apply` |
| reapply | `POST /api/v1/reapply` | `iw/reapply` |
| destroy | `POST /api/v1/destroy` | `iw/destroy` |

The token must carry the scope (API Gateway and `route_scopes.rs`); none
implies another.

## Modes

`AUTH_PROJECT_ACCESS` picks one:

* `claim` (default): today's behaviour, no Rego. The token's allowed-projects
  claim (`AUTH_ALLOWED_PROJECTS_CLAIM`, default `custom:allowed_projects`)
  grants a project for every action. The local server (`internal-api-local`)
  keeps `LOCAL_ALLOWED_PROJECTS`.
* `entitlements`: plain reads stay the claim check above. Sensitive reads and
  plan, apply, reapply and destroy need the project in the claim **and** the
  access authz (Rego, stored in the access table) to allow them. Humans'
  input carries the Identity Center permission sets the Cognito trigger wrote
  at sign-in. AWS builds only: other builds answer 503 for them.

**CI tokens always go through the authz**, in both modes, for sensitive
reads and deployments: their deploy grants live there. CI therefore needs the
access table configured in every mode. People in claim mode keep the claim
check alone.

Plain reads never touch the access table, in either mode: they use the claim,
and the route's `iw/read` scope is checked at API Gateway. For humans
that means the access token must carry the claim too; the trigger adds it
from V2 on.

Plan, apply, reapply and destroy are decided on the final payload, right
before the runner starts (the request body for apply and plan, the stored
deployment record for reapply and destroy), so the authz sees exactly what
will be changed. The account claim is also checked up front, before any work.

CI tokens are the ones minted by the token bridge (`token_use == "access"` and
`client_id == M2M_CLIENT_ID`). Route scopes (`route_scopes.rs`) are still
checked in Rust first, in both modes.

Time-limited extra access comes from Identity Center itself (a temporary
permission set assignment); the trigger picks it up at the next sign-in or
token refresh.

## Configuration

| Var | Values | Default |
|---|---|---|
| `AUTH_PROJECT_ACCESS` | `claim` / `entitlements` | `claim` |
| `AUTH_ACCESS_TABLE_NAME` | table name (`infraweave-access-<environment>`) | unset: entitlements mode denies everyone (503, logged) |
| `AUTH_ACCESS_TABLE_REGION` | region of the table (primary region) | the Lambda's region |
| `AUTH_ENTITLEMENTS_MAX_AGE_SECONDS` | for items without `expires_at` only: older than this are ignored | `90000` (25 h) |

An unknown `AUTH_PROJECT_ACCESS` means `entitlements` (and 503 until fixed). A
bad max age falls back to the default. The permission set -> scopes mapping
is in the authz, not in env vars.

## Entitlements expiry

The trigger writes `expires_at` (epoch seconds) on every entitlements item:
the login session length plus one access-token lifetime after the write, so
it always outlives the session; every sign-in and refresh moves it forward.
The table's DynamoDB TTL is on the same attribute. TTL deletion is lazy (it
can take days), so the API treats an item as gone once `now >= expires_at`.
Items written before the trigger set `expires_at` fall back to
`AUTH_ENTITLEMENTS_MAX_AGE_SECONDS`.

The Lambda's execution role needs `dynamodb:GetItem` on the table (and use of
its KMS key through DynamoDB), nothing else. The table is read-only to the
API.

## The access authz

Item `PK = AUTHZ#access`, `SK = CURRENT`, written by Terraform
(`api_access_rego_policy`) with attributes `rego` and `updated_at` (RFC 3339,
when Terraform last changed the text). The API reads it with GetItem,
compiles it with regorus and reuses it for 60 s. A missing item, a compile or
evaluation error, or an output of the wrong shape is a 503
`temporarily_unavailable`, logged with the reason.

Two more items share the shape, both read as text and cached for 60 s:
`AUTHZ#exchange` ([../token_exchange/README.md](../token_exchange/README.md))
and `AUTHZ#publish` ([../publish_auth/README.md](../publish_auth/README.md)).

Package `infraweave.access`. Input:

```json
{
  "caller": "human",
  "scope": "iw/apply",
  "project": "222222222222",
  "username": "IDP_alice@example.com",
  "permission_sets": { "222222222222": ["PowerUserAccess"] },
  "claim_projects": ["…"],
  "scopes": ["iw/read", "iw/apply"],
  "claims": { "auth_time": 1795181000, "…verified claims…": "…" },
  "now": 1795181300,
  "request": {
    "action": "apply", "project": "222222222222", "region": "eu-west-1",
    "environment": "github/repo", "deployment_id": "stack/stack-aa",
    "kind": "stack", "name": "stack_aa", "track": "stable", "version": "2.1.0",
    "auto_remediate": false
  }
}
```

* `caller`: `human` or `ci`.
* `scope` (the scope the route needs, e.g. `iw/apply`) and
  `project`: only for a request decision; left out when only `projects` is
  needed (`/auth/access`).
* `username`: the Cognito username (`username` or `cognito:username`), or
  `infraweave:principal` for CI.
* `permission_sets`: a fresh entitlements item's `accounts` for humans; `{}`
  when there is none, it is stale, or the caller is CI.
* `claim_projects`: the allowed-projects claim split on commas.
* `scopes`: the token's scopes.
* `now`: the API's clock (epoch seconds).
* `request`: what a plan, apply, reapply or destroy will change; absent for
  reads and sensitive reads. `kind` is `module` or `stack`.

Outputs:

* `projects`: object, project id -> set (array) of project scopes, each one
  of `iw/read`, `iw/graph`, `iw/logs`, `iw/changes`, `iw/cost`, `iw/plan`,
  `iw/apply`, `iw/reapply`, `iw/destroy`. Keys must match `^[A-Za-z0-9._-]{1,128}$`. Undefined
  means no projects; any other scope is an error (503), so a typo cannot
  silently change access.
* `allow`: boolean for `input.project` + `input.scope`. Undefined means deny.
* `deny_reasons`: optional set explaining a deny beyond a missing scope:
  `sign_in_age`, `not_granted`, `auto_remediate`. Anything else is an error.

[`access.rego`](access.rego) is the example authz and Terraform's default
(they must stay byte-identical):

* People get the scopes of all their permission sets in an account combined:
  `ReadOnlyAccess` -> read; `DeveloperAccess` -> read, the sensitive reads and plan;
  `PowerUserAccess` -> everything; anything else -> read. Plan, apply, reapply and
  destroy also need `now - claims.auth_time <= 3600`.
* CI tokens get their claimed accounts, each with the token's project scopes.
  Plan, apply, reapply and destroy also need the deployment's module or stack
  in the token's deploy grants (`infraweave:grants`.deploy[kind]).
* An apply that turns on automatic drift remediation also needs reapply in
  the account, since the reconciler will reapply it later.

Its tests in `tests.rs` load it with `include_str!`.

## Decision order (sensitive reads and deployments)

1. Route scope check (`route_scopes.rs`).
2. The project must be in the token's allowed-projects claim, as for reads
   -> otherwise 403 `{"error":"Access denied to this project"}`.
3. No `username` / `cognito:username` claim (humans) -> 403
   `Access denied: no username in token`.
4. Evaluate the authz. `allow == true` -> the handler runs.
5. Otherwise:
   * no `projects[project]` -> 403 `{"error":"Access denied to this project"}`;
   * the scope is not in `projects[project]` -> 403 `insufficient_access` with
     `scopes` and `required_scope`, e.g.
     `"Your access in 111111111111 (ReadOnlyAccess) allows iw/read; apply needs iw/apply"`
     (the permission sets are listed for humans only);
   * `sign_in_age` -> 403 `reauthentication_required` ("This action needs a
     sign-in from the last 60 minutes; sign in again");
   * `not_granted` -> 403 `insufficient_access`, "<principal> may not apply
     stack network_core: not in its deploy grants", with `deployment_id`;
   * `auto_remediate` -> 403 `insufficient_access`, "Automatic drift
     remediation also needs iw/reapply in <project>".

Any table or authz error -> 503 `{"error":"temporarily_unavailable"}` for
those requests (reads are unaffected). Entitlements are cached per username
for 30 s.

The token-scoped lists (`GET /api/v1/projects`,
`/api/v1/fleet/deployments/{region}`, `/api/v1/deployments/module/{region}/{module}`)
are reads: they list the token's claim in both modes.

## Endpoints

`GET /api/v1/auth/access` (scope `iw/read`) evaluates the authz and
returns which scopes the caller can use per project:

```json
{
  "username": "IDP_alice@example.com",
  "caller": "human",
  "project_access": "entitlements",
  "token_scopes": ["iw/plan", "iw/read", "openid"],
  "projects": {
    "222222222222": {
      "scopes": ["iw/plan", "iw/read"],
      "not_in_token": ["iw/apply", "iw/destroy", "iw/reapply"]
    }
  },
  "entitlements_updated_at": 1795180005,
  "entitlements_expires_at": 1795270005
}
```

The projects are the token's claim. Per project the allowed scopes are every
project scope in claim mode, and `iw/read` plus the authz's
`projects[project]` in entitlements mode. `scopes` is the part the token
carries; `not_in_token` is the rest (sign in with those scopes to use them).
The timestamps are the stored item's, even when expired; null for CI and in
claim mode.

`GET /api/v1/meta` reports `auth.scopes` (`OIDC_SCOPES`, or null).

## Tests

`store::memory::MemoryAccessStore` stands in for DynamoDB, and
`TEST_OVERRIDE` (a task-local) gives one test its own configuration and
table, so router tests run in parallel without touching the environment.
