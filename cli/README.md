# CLI

Command-line interface for InfraWeave. Used to publish modules, providers, and stacks, apply/destroy deployments, and inspect resources.

## Execution modes

### 1. HTTP mode (preferred)

```
CLI → HTTP → internal-api server → DynamoDB / S3
```

**Setup:** Start the local server, then log in once to store the endpoint:

```bash
LOCAL_INFRA=1 PORT=9090 cargo run -p internal-api-local --features swagger
```

```bash
cargo run -p cli -- login --api-endpoint http://127.0.0.1:9090
```

This stores the endpoint in `~/.infraweave/tokens.json`. All subsequent CLI commands automatically use HTTP mode; no flags or environment variables required.

**Example commands:**

```bash
cargo run -p cli -- provider list
cargo run -p cli -- module list dev
cargo run -p cli -- stack list dev

cargo run -p cli -- provider publish ./integration-tests/providers/aws-5 --version 0.1.3
cargo run -p cli -- module publish dev ./integration-tests/modules/s3bucket-simple --version 1.2.3
cargo run -p cli -- stack publish dev ./integration-tests/stacks/bucketcollection-dev --version 0.0.1
```

Commands that work with deployments require `--project` (and `--region` for region-scoped commands):

```bash
cargo run -p cli -- plan integration-tests/claims/s3bucket-dev-claim.yaml --project 123456789012
cargo run -p cli -- deployments list --project 123456789012 --region us-west-2
```

Alternatively, set `INFRAWEAVE_API_ENDPOINT` instead of running `login`:

```bash
INFRAWEAVE_API_ENDPOINT=http://127.0.0.1:9090 cargo run -p cli -- module list dev
```

#### Logging in from CI (`login --ci`)

CI jobs log in without a browser or AWS credentials by exchanging the CI system's OIDC token for an InfraWeave access token (`POST /api/v1/auth/exchange`):

```bash
infraweave login --api-endpoint https://<api> --ci [--oidc-token-file <PATH>] [--audience <AUD>] [--scope <SCOPES>]
```

The OIDC token is taken from the first available source:

1. `--oidc-token-file <PATH>`: a file containing the token
2. the `INFRAWEAVE_OIDC_TOKEN` environment variable
3. GitHub Actions, requested with audience `--audience` (default `infraweave`). The workflow or job needs `permissions: id-token: write`.

The access token is stored in `~/.infraweave/tokens.json` like an interactive login. It has no refresh token; when it is about to expire (60 s early), the CLI fetches a new OIDC token from the same source and exchanges it again.

```yaml
permissions:
  id-token: write
  contents: read
steps:
  - run: infraweave login --api-endpoint https://<api> --ci
  - run: infraweave module publish dev ./module --version 0.0.0-dev
```

The login step is optional: if `INFRAWEAVE_API_ENDPOINT` is set, there is no tokens file, and an OIDC token is available (`INFRAWEAVE_OIDC_TOKEN`, or GitHub Actions with `id-token: write`), each command exchanges a token in memory with the default audience. Nothing is written to disk in that mode.

If the API sits behind a WAF IP allowlist that GitHub-hosted runners are not on, set `INFRAWEAVE_CI_HEADER` (e.g. `${{ secrets.INFRAWEAVE_CI_HEADER }}`) to the environment's CI header value. The CLI then sends it as `x-infraweave-ci` on every API request, and the WAF lets those requests through from the runner IP ranges it is configured with. It is a shared filter value, not a credential; the OIDC exchange still decides access.

Exchange errors show the server's OAuth `error` and `error_description`. A 401 means the OIDC token was not accepted (expired, untrusted issuer or wrong audience), a 403 means this repository or workflow has no publish grant, and a 503 means token exchange is not configured on that environment.

#### Bearer token

After an interactive `login`, the CLI sends the **access token** as the bearer when its `scope` claim contains at least one `iw/` scope, and the ID token otherwise. The CLI chooses the scopes itself: `infraweave login` asks for read and the sensitive reads (`openid email profile iw/read iw/graph iw/logs iw/changes iw/cost`). If the identity provider does not offer the `iw/` scopes yet (`invalid_scope`), it signs in again without them. `--scope "<scopes>"` adds scopes to that list (see below). Identity shown in records ("initiated by") still comes from the ID token. CI logins always send their access token.

To change things, sign in with the scope it needs on top of the default; `--scope` takes space- or comma-separated scopes, sent exactly as given (no prefix is added, so write `iw/apply`, not `apply`), and always signs in again (a fresh sign-in at the identity provider). The CLI prints the scopes it requests before it opens the browser. Each login replaces the scopes of the one before:

```bash
infraweave login --scope iw/apply                 # default + iw/apply
infraweave login --scope iw/plan,iw/destroy       # default + plan and destroy
infraweave login --scope iw/module:publish        # default + iw/module:publish
infraweave login                                  # back to read only
```

Deployment scopes work for 60 minutes after that sign-in; after that the API answers `reauthentication_required` and you sign in again. A command whose scope your sign-in lacks is refused by API Gateway with 403; the CLI then tells you to sign in with `--scope`.

#### Project access

Each action needs its own scope: `iw/read` for plain reads; `iw/graph`, `iw/logs`, `iw/changes` and `iw/cost` for graphs, job logs, change records/plan details and cost; and `iw/plan`, `iw/apply`, `iw/reapply` or `iw/destroy` for the deployment commands. Your token must carry the scope (it gets the scopes your `login` asked for), and every request's project must be in your token's project list. When the API uses entitlements (`AUTH_PROJECT_ACCESS=entitlements`), the sensitive reads and deployment commands also need the scope in that project, which the access policy derives from your IAM Identity Center permission sets there. Changes to your assignments take effect at your next `login` or token refresh. CI tokens get their projects and scopes from the token itself.

```bash
# Show who you are and which scopes you can use in each project
infraweave access
infraweave access --json
```

When the project does not give you the scope the action needs (`insufficient_access`), the error shows the API's description, e.g. `Your access in 111111111111 (ReadOnlyAccess) allows iw/read; apply needs iw/apply`. To get more access, ask for a permission set assignment that allows it (it can be a temporary assignment in Identity Center). `infraweave access` also lists scopes a project allows but your token lacks; sign in again to get them.

**How it works:** When an API endpoint is configured, `is_http_mode_enabled()` returns true and the CLI routes operations through the `http_client` crate's HTTP API functions directly. No cloud SDK calls are made.

### 2. Legacy (AWS)

```
CLI → Lambda function invocation → DynamoDB
```

Uses AWS IAM credentials. No login or API endpoint needed.

```bash
AWS_PROFILE=central AWS_REGION=us-west-2 cargo run -p cli -- module list dev
AWS_PROFILE=central AWS_REGION=us-west-2 cargo run -p cli -- module publish dev ./my-module stable
```

**Characteristics:**
- IAM-based authentication via Lambda invocation
- Lambda authorizes and assumes roles into workload accounts
- No token refresh logic, no API Gateway quotas

### 3. Legacy (Azure)

```
CLI → Azure Function invocation → Cosmos DB / Blob Storage
```

```bash
CLOUD_PROVIDER=azure cargo run -p cli -- module list dev
```

## Provider selection

The active cloud provider is determined by `provider_name()` in `env_common`:

1. `CLOUD_PROVIDER` or `PROVIDER` env var (explicit override)
2. HTTP mode auto-detected when `INFRAWEAVE_API_ENDPOINT` is set or `~/.infraweave/tokens.json` has an `api_endpoint` → selects `HttpCloudProvider`
3. Defaults to `aws` (legacy Lambda function invocation)

## Development

For rapid iteration against a live cloud account:

```bash
AWS_PROFILE=central AWS_REGION=us-west-2 cargo run -p cli -- <COMMAND> <ARG1> ...
```

For local development, use `internal-api-local` as described in [HTTP mode](#1-http-mode-preferred) above.
