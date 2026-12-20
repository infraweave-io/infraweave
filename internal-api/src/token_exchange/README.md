# Token exchange (CI workload login)

`POST /api/v1/auth/exchange` lets a CI job trade the OIDC token its CI system
gives it (GitHub Actions, GitLab, ...) for an InfraWeave access token, without
storing any long-lived secret in the CI system. It follows the shape of
[RFC 8693](https://www.rfc-editor.org/rfc/rfc8693) token exchange.

The route has no API Gateway authorizer: the subject token in the body is the
credential, and this module verifies it.

Source: [`mod.rs`](mod.rs).

## Flow

1. Parse the request. `subject_token` is required; `grant_type` and
   `subject_token_type` are optional but must have the RFC 8693 values when
   present.
2. Read `iss` and `kid` from the token **without trusting them**. `iss` must be
   an exact key of `AUTH_EXCHANGE_TRUSTED_ISSUERS`, and the header `alg` must be
   in that issuer's `algorithms` list.
3. Fetch the issuer's JWKS via OIDC discovery
   (`{iss}/.well-known/openid-configuration` -> `jwks_uri`, both https, the
   document's `issuer` must equal `iss`). Cached per issuer for 10 minutes; an
   unknown `kid` triggers at most one refetch per 60 seconds per issuer.
4. Verify the signature, `iss`, `aud` (must contain the configured audience),
   `exp` (required), `nbf` and `iat` with 30 seconds of leeway. Only now are the
   claims trusted.
5. Evaluate the Rego authz (`package infraweave.exchange`).
6. Validate the authz output (see below) and intersect scopes.
7. Call the token endpoint with `client_credentials` on the bridge client,
   passing the authz claims through `aws_client_metadata` for the Cognito pre
   token generation trigger.

## Request and response

```json
{
  "grant_type": "urn:ietf:params:oauth:grant-type:token-exchange",
  "subject_token": "<CI OIDC JWT>",
  "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
  "scope": "iw/publish iw/read"
}
```

```json
{
  "access_token": "...",
  "issued_token_type": "urn:ietf:params:oauth:token-type:access_token",
  "token_type": "Bearer",
  "expires_in": 3600,
  "scope": "iw/publish iw/read"
}
```

Errors use the OAuth shape `{"error": "...", "error_description": "..."}`.
Descriptions are generic; the reason is only logged.

| Status | `error` | When |
|---|---|---|
| 400 | `invalid_request` | Malformed body, wrong `grant_type`/`subject_token_type`, bad scope characters |
| 401 | `invalid_token` | Untrusted issuer, disallowed algorithm, unknown `kid`, bad signature, expired, wrong audience |
| 403 | `access_denied` | Authz denied, authz output rejected, or no scopes granted |
| 502 | `server_error` | Parameter store, access table, JWKS, authz evaluation or token endpoint failure |
| 503 | `temporarily_unavailable` | The exchange is not configured |

Responses carry `Cache-Control: no-store`.

## Configuration

| Variable | Description |
|---|---|
| `AUTH_EXCHANGE_TRUSTED_ISSUERS` | JSON object `{"<issuer url>": {"audience": "<aud>", "algorithms": ["RS256"]}}`. Issuers must be https; only asymmetric algorithms are accepted. Unset, empty or `{}` disables the exchange (503). |
| `AUTH_ACCESS_TABLE_NAME` | Access table holding the Rego source as item `PK=AUTHZ#exchange`, `SK=CURRENT` (`rego`, `updated_at`). `AUTH_ACCESS_TABLE_REGION` names its region when it is not the Lambda's. Unset -> 503. |
| `M2M_CLIENT_ID` | Bridge app client id. Unset -> 503. |
| `M2M_CLIENT_SECRET_PARAMETER` | Cloud parameter name (SSM SecureString on AWS) holding the bridge client secret. Unset -> 503. |
| `M2M_TOKEN_ENDPOINT` | Token endpoint. Optional; defaults to the token bridge's endpoint (`OIDC_TOKEN_ENDPOINT`, or discovered from `OIDC_ISSUER_URL`). |
| `AUTH_EXCHANGE_PARAMETER_CACHE_TTL_SECONDS` | Warm-process cache TTL for the client secret. Default `300`. |

The client secret is read through `env_common::interface::read_config_parameter`
and the authz from the access table (cached for 60 s), both after the subject
token has been verified. If a value is not cached and cannot be read, the
exchange fails closed.

## Authz contract

Input:

```json
{
  "issuer": "https://token.actions.githubusercontent.com",
  "claims": { "...": "verified subject token claims" },
  "requested_scopes": ["iw/publish", "iw/read"]
}
```

Rules read from `package infraweave.exchange`:

| Rule | Type | Default |
|---|---|---|
| `allow` | bool | `false` |
| `claims` | object | `{}` |
| `scopes` | array or set of strings | `[]` |

The output is checked before anything is sent to the token endpoint:

- `claims` keys must be in the trigger's allowlist: `infraweave:principal`,
  `infraweave:grants`, `infraweave:ref`, `infraweave:workflow_ref`, and the
  projects claim (`custom:allowed_projects`, or `AUTH_ALLOWED_PROJECTS_CLAIM`).
- `infraweave:principal` is required and must be a non-empty string. It is
  the identity the API logs and attributes actions to: `AUTH_USERNAME_CLAIMS`
  defaults to `infraweave:principal,sub,cognito:username,email`, because every
  M2M token has the same `sub` (the bridge client id).
- Values must be strings, numbers, bools, arrays of strings or objects.
- The projects claim must be a comma-separated string of project ids, since
  the API splits it on commas.
- Granted scopes are `scopes` intersected with the requested scopes, or all of
  `scopes` when none were requested. An empty result is `access_denied`.
- Every scope the authz grants must exist on the Cognito resource server,
  or Cognito rejects the whole token request with `invalid_scope`. Add a new
  scope to the resource server before any authz grants it.

## Scopes

| Scope | Allows |
|---|---|
| `iw/read` | Every other `GET` route, `POST /api/v1/provider/download` |
| `iw/graph`, `logs`, `changes`, `cost` | The sensitive reads (graphs, job logs, change records and plan details, cost) |
| `iw/plan`, `apply`, `reapply`, `destroy` | `POST /api/v1/plan`, `/apply`, `/reapply`, `/destroy` |
| `iw/module:publish`, `stack:publish` | Publish modules / stacks |
| `iw/module:promote`, `stack:promote` | Promote modules / stacks to another track |
| `iw/module:deprecate`, `stack:deprecate` | Deprecate module / stack versions |
| `iw/provider:publish`, `policy:publish` | Publish providers / policies |

Each route needs exactly its own scope; none implies another. The shipped
GitHub authz gives a trusted run (main, push/workflow_dispatch/schedule) the
read scopes, plan, apply, reapply and destroy, plus `publish:<kind>` for each
kind its grant may publish; every other run gets read, plan, logs and changes.

Grants (`grants` in the authz, by `repository_id`): `module`, `stack`,
`provider`, `policy` (what it may publish), `deploy` (`{"module": [...],
"stack": [...]}`: whose deployments it may plan, apply, reapply and destroy)
and `projects` (its accounts). They travel in the `infraweave:grants` claim;
the API's access authz enforces the deploy grants per request (see
[`../access/README.md`](../access/README.md)).

The API checks them per route ([`../route_scopes.rs`](../route_scopes.rs)).
`AUTH_SCOPE_ENFORCEMENT=bridge` (the default) checks only tokens minted by
this bridge (`token_use` `access` and `client_id` = `M2M_CLIENT_ID`);
`AUTH_SCOPE_ENFORCEMENT=all` checks every JWT caller, once human tokens carry
scopes too. A write route that is not in the mapping is denied.

## Token endpoint call

```
POST <token endpoint>
Authorization: Basic base64(client_id:client_secret)
Content-Type: application/x-www-form-urlencoded

grant_type=client_credentials
&scope=<granted scopes, space separated>
&aws_client_metadata=<JSON string of {"infraweave_claims": "<JSON string of claims>"}>
```

Cognito client metadata values must be strings, so the claims object is
encoded twice. The pre token generation trigger reads it with
`json.loads(event["request"]["clientMetadata"]["infraweave_claims"])` and
should copy only the allowlisted keys into the access token.

## Authz examples

| Authz | Use case |
|---|---|
| [`exchange_github.rego`](exchange_github.rego) | GitHub Actions: pin org id, per-repository grants keyed by `repository_id`, pinned shared workflows, no `pull_request_target`. `refs/heads/main` from `push`, `workflow_dispatch` or `schedule` (optionally only in a named GitHub environment) gets read, plan, apply, reapply, destroy and publish; every other run gets read + plan |

The issued tokens are then authorized for publishing by the publish policy;
[`../publish_auth/m2m_bridge_raw.rego`](../publish_auth/m2m_bridge_raw.rego)
reads `infraweave:grants` and restricts non-main `infraweave:ref` to `dev`.

Both examples are compiled into the test suite via `include_str!`.
