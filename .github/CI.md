# GitHub Actions: Workflows, Scripts & Fork Setup

This document describes the CI/CD layout under `.github/`, how workflows and scripts fit together, and how to customize and run the same pipeline on a fork (e.g. on your own default branch).

---

## Workflows

### Triggers and `ci.yml`

All CI jobs are in one reusable workflow, `ci.yml`, which has no triggers of its own. Each trigger is a small workflow that calls it, so each one can be disabled in the Actions UI or filtered on its own, and they all run the same jobs:

| File | Workflow | Runs on | macOS |
|------|----------|---------|-------|
| `ci_main_on_pr.yml` | **CI (main) on PR** | Pull requests to `main` | No |
| `ci_main_on_push.yml` | **CI (main) on push** | Pushes to `main` | Yes |
| `ci_main_on_dispatch.yml` | **CI (main) manual** | By hand, with a `mode`: `build`, `pre-release` or `release` | Optional for `build`, always for the release modes |

On pull requests, drafts are skipped (CI and **Ok to Auto-merge** report as skipped) and marking one ready for review runs it. A newer run for the same pull request cancels the one in progress. **Ok to Auto-merge** lives in `ci_main_on_pr.yml` and passes if every job did.

A change that breaks only macOS shows up after the merge, as a failed run on `main`. Releases build for macOS too, so none can go out until it is fixed.

In the release modes, on `main` only, `ci_main_on_dispatch.yml` calls `release.yml` once all of `ci.yml` is green. It creates the GitHub release with the binaries and wheels, optionally publishes to PyPI (`PYPI_PUBLISH`), and for `release` deploys the docs.

`ci.yml` takes these inputs:

| Input | Meaning |
|-------|---------|
| `mode` | `build` (default), `pre-release` or `release` |
| `macos` | Also build for macOS (default `true`; releases always do) |
| `release_branch` | The branch that releases |

### Jobs in `ci.yml`

```mermaid
flowchart LR
  setup --> ab[arm64 binaries] & mb[amd64 binaries] & aw[arm64 wheel] & rest["amd64 wheel, sdist, macos binaries, macos wheel"]
  bt[build-tests] --> unit & integration
  bt & ab & af[arm64 fasttime] --> e2e
  bt & aw --> sdk[python-sdk]
  ab & aw --> docs
  deny[cargo-deny] & fdeny[fasttime cargo-deny] & ab & mb & af & mf[amd64 fasttime] --> images
  lint
```

A job waits only for the jobs whose artifacts it uses; `images` also waits for both `cargo-deny` jobs. It doesn't wait for the tests, so a release or pre-release whose tests fail has already pushed and attested its versioned images. The GitHub release, PyPI and the docs do wait for everything.

| Job | What it does |
|-----|--------------|
| `setup` | Calculates the version, checks and lists the binaries, and decides whether images are pushed |
| `lint`, `cargo-deny` | fmt and clippy; advisories, bans, licenses and sources |
| `fasttime cargo-deny` | The same checks for `terraform_runner/fasttime`, which is outside the workspace and has its own `Cargo.lock` |
| `<platform> binaries` | The binaries of one target. Linux is built with `cross`, macOS natively |
| `<platform> fasttime` | Runs the tests of `terraform_runner/fasttime` and builds it as a static musl binary, natively on each architecture. The version is not in it, so these jobs don't wait for `setup` |
| `<platform> wheel`, `sdist` | The Python package: one wheel per Python version, and the source distribution |
| `build-tests` | Compiles all tests into one nextest archive, uploaded with the `cargo-nextest` that made it |
| `unit`, `integration` | Run the archive. Integration tests run in shards, for aws and azure |
| `e2e` | End-to-end tests with the archive, the arm64 binaries and the arm64 fasttime |
| `python-sdk` | The Python SDK's tests with the archive and the arm64 wheels, once per Python version we release |
| `docs` | Builds the site. See [Documentation](#documentation) |
| `images` | Calls `docker.yml`, which builds every image for both architectures. The runner comes as `runner:<version>`, for production, and `runner:<version>-fasttime`, for `infraweave local up --speedup`. Pushes them for releases, and for pull requests if the repository variable `PUSH_PR_IMAGE` is `true` |

Three rules keep the run fast and its graph readable:

- **Need only what you use.** Every extra entry in `needs` can delay the job.
- **No matrix over platforms.** A job that needs a matrix waits for all of it. A matrix is fine where nothing needs just one leg: the integration shards, the Python versions and the images.
- **Share steps through composite actions** in `.github/actions/` (`build-binaries`, `build-fasttime`, `build-python`, `setup-tests`, ...), not through more workflows. GitHub shortens the names of jobs in nested workflows, which hides the platform.

To add a platform, add it to `default.targets.json` and `default.binaries.json`, copy the jobs you need, and add its target to `JOB_TARGETS` in `setup`.

### Other workflows

| Workflow | Purpose |
|----------|---------|
| **docker.yml** | Builds Docker images from the binaries, and with `push` pushes and attests them. Can be run by hand with the binaries of an earlier run (`binaries_from`), which must have the fasttime binaries for the `runner-fasttime` image. |
| **release.yml** | Creates the GitHub Release with binaries and wheels; optionally publishes wheels to PyPI; deploys the docs. |

### Image mirror: `image_mirror.yml`

#### Which mirror is used

CI pulls from the **public upstream mirror `ghcr.io/infraweave-io/infraweave`** by default, so a fork works without mirroring anything itself. The mirror is **pull only**: built images are always pushed to `ghcr.io/${{ github.repository }}`, and `image_mirror.yml` always copies into `ghcr.io/${{ github.repository }}`.

To use your own mirror instead (e.g. to try a new image before it is in upstream), run **Mirror Docker Images to GHCR** on your fork and set the repository variable **`IMAGE_MIRROR_REPOSITORY`** to your lowercase `owner/repo`. The host is always `ghcr.io`. `ci.yml` and `docker.yml` then pull from `ghcr.io/<IMAGE_MIRROR_REPOSITORY>`.

#### How it works in integration tests

Integration tests start several container images (floci, floci-az, Python for the Azure test API, k3s, Jaeger, OpenTofu, syft, the testcontainers ryuk reaper). To avoid Docker Hub throttling, CI pulls those images from the GHCR mirror instead.

- **Environment variable:** `DOCKER_IMAGE_MIRROR` must be a **registry prefix only** (no JSON), for example `ghcr.io/owner/repo`. `ci.yml` sets it to `ghcr.io/<IMAGE_MIRROR_REPOSITORY>` (default `ghcr.io/infraweave-io/infraweave`). For local runs, export the same shape if you want mirrored pulls.
- **Code:** `integration-tests/src/scaffold.rs` defines a helper `get_image_name(original_image, tag)`.
  - If `DOCKER_IMAGE_MIRROR` is unset or empty, it returns `(original_image, tag)` unchanged (upstream image references).
  - If it is set, it matches `original_image` against a fixed list of upstream names (for example `floci/floci`, `rancher/k3s`) and maps each to a **short mirror basename** (for example `floci`, `k3s`). That basename must match the image part of the `to` field in `.github/vars/default.image_mirror.json` (e.g. `to: "floci:2.5.0"` → basename `floci`). It then returns `(format!("{prefix}/{basename}"), tag)`.
  - Any upstream image **not** handled in that `match` is left as the original reference even when the prefix is set, so new services need an explicit mapping in code.
- **OpenTofu:** module/stack publishes run the OpenTofu image for the provider lock (`utils/src/terraform.rs`), overridable with `INFRAWEAVE_TF_IMAGE`. The `setup-tests` action sets it to `<DOCKER_IMAGE_MIRROR>/opentofu:<version>`, with the version read from `.tofu-version` (see **OpenTofu version** below).
- **syft:** module/stack builds with `--generate-sbom` run `anchore/syft:v1.44.0` to produce the providers SBOM (`utils/src/terraform.rs`), overridable with `INFRAWEAVE_SYFT_IMAGE`. The `setup-tests` action sets it to the mirror's `syft:v1.44.0`.
- **Private mirrors:** testcontainers reads the `docker login` credentials itself. The pulls that go through bollard directly (the OpenTofu and syft images, and the Python base image of the Azure test API that is pulled before the testcontainers BuildKit build) use `env_utils::pull_image`, which reads the same credentials from the docker config (`$DOCKER_CONFIG` or `~/.docker/config.json`). The `setup-tests` action logs in to GHCR before the integration, end-to-end and Python SDK tests, so private GHCR packages work as long as the repository has read access to them.

#### Base images in Docker builds

The Dockerfiles take their base images as build args that default to the upstream image (`ALPINE_IMAGE`, `DISTROLESS_IMAGE`, `LAMBDA_ADAPTER_IMAGE`). Each `*/bake.hcl` has an `IMAGE_MIRROR` variable: when it is set, the args point at `<IMAGE_MIRROR>/<to>`; when empty (the default, e.g. local `build_image.sh` runs), the Dockerfile defaults are used. `docker.yml` sets `IMAGE_MIRROR` to `ghcr.io/<IMAGE_MIRROR_REPOSITORY>`. `internal-api/Dockerfile.azure.debian` is not built by any bake file, so its base image is neither mirrored nor a build arg.

The SBOM attestation (`type=sbom`) is generated by BuildKit's scanner image, `docker/buildkit-syft-scanner:stable-1`. The `sbom()` function in each bake file points it at the mirror when `IMAGE_MIRROR` is set. This is separate from `INFRAWEAVE_SYFT_IMAGE`, which is only used for the providers SBOM.

#### Populate the mirror

**Mirror Docker Images to GHCR** (`image_mirror.yml`) is a standalone workflow. It runs weekly (Mondays 04:23 UTC) with the full list in `infraweave-io/infraweave` only, so moving tags such as `cc-debian12:latest` pick up upstream fixes, and can be run manually (`workflow_dispatch`) in any repository. It copies each `from` image (amd64 + arm64) to `ghcr.io/<repository>/<to>`, so images are cached under your repo and pulls in CI hit GHCR instead of Docker Hub (or other upstream registries).

- **Inputs:** `from` and `to` (optional). Set both to mirror just that one image, e.g. to add a new image or retry one that failed. Leave both empty to mirror the full list. Setting only one is an error.
- **List:** `.github/scripts/image_mirror_list.sh` builds the list when no inputs are given:
  - `.github/vars/default.image_mirror.json`;
  - the OpenTofu image `ghcr.io/opentofu/opentofu:<version>` → `opentofu:<version>`, with the version read from `.tofu-version` in the repo root;
  - the GitHub Actions repository variable **`DOCKER_IMAGE_MIRROR`**, if set: a **JSON array** of `{ "from", "to" }` objects **merged** on top, where a row with the same `from` **replaces** the earlier one (see the script’s `jq` merge).
- **Copy:** `.github/scripts/image_mirror_copy.sh` copies the images **one at a time** in a single job (running them in parallel caused failures). It continues past a failed image, writes a ✅/❌ table to the job summary, and fails the job if any image failed.
- **Docker Hub (optional):** Set secrets **`DOCKERHUB_USERNAME`** and **`DOCKERHUB_TOKEN`** if you want authenticated pulls and higher rate limits; the workflow logs in to Docker Hub only when `DOCKERHUB_USERNAME` is non-empty.

Run this workflow manually after changing the list or `.tofu-version` (forks: also periodically) so GHCR contains the tags your tests resolve to.

#### Adding a new image

##### Fork or private use only

- Extend the mirror list via the repository variable **`DOCKER_IMAGE_MIRROR`** (JSON array merged as above), or edit `.github/vars/default.image_mirror.json` on your fork if you prefer not to use the variable.
- Add a **new arm** to the `match` in `get_image_name` in `integration-tests/src/scaffold.rs` so the upstream `original_image` maps to the same short name as the `to` field’s image component. Without that change, tests keep pulling the upstream image even when the mirror job pushes to GHCR.
- Ensure GHCR packages are visible to the workflows or actors that pull them (package permissions), run **Mirror Docker Images to GHCR**, and set **`IMAGE_MIRROR_REPOSITORY`** to your `owner/repo` so CI pulls from your mirror.

##### Contributing back to infraweave

- Add a `{ "from", "to" }` entry to `.github/vars/default.image_mirror.json` using the same naming convention as existing rows (`to` is `basename:tag` under this repository’s GHCR path).
- Extend `get_image_name` in `integration-tests/src/scaffold.rs` with the new upstream image string and matching short basename (or, for a Dockerfile base image, add a build arg and set it with `mirrored(...)` in the bake file).
- Open a PR so default CI and the mirror workflow stay in sync.
- After the PR merges, a maintainer runs **Mirror Docker Images to GHCR** (or with `from`/`to` for just the new image) so the upstream mirror has it.

### Documentation

The `docs` job in `ci.yml` builds the MkDocs site (Rust + Python, CLI reference, MkDocs Material) with the arm64 CLI binary and wheel from the same run, so it compiles nothing.

- **On a `release` run on `main`:** the job uploads the site, and `release.yml` deploys it to **GitHub Pages**.
- **On pull requests (to `main`):** the job uploads a **docs-preview** artifact (7-day retention); if the PR is from the same repo, it comments on the PR with instructions to download and view the preview.

---

## Caching

Caching (Rust cache, Docker layer cache, cibuildwheel cache, etc.) is configured so that **cache, if saved, is only saved (written) on the repository’s default branch**. All branches can **restore** cache; only the default branch **saves** it. This avoids filling the cache with many branch-specific entries and keeps cache keys stable.

- **Where this is used:** `save-if: ${{ github.ref == format('refs/heads/{0}', github.event.repository.default_branch) }}` (or equivalent) appears in:
  - **ci.yml**, and its actions **build-binaries** and **build-python** – Rust cache (`Swatinem/rust-cache`) only saves on the default branch. The jobs that run the nextest archive use no Rust cache.
  - **docker.yml** – `cache-image` and `cache-binary` are enabled only on the default branch; Docker layer cache is written only there.

**Implication for forks:** If your fork uses a **different** branch as its development or release branch (e.g. `master` or `trunk`), you should **set that branch as the repository’s default branch** in GitHub (Settings → General → Default branch). Then cache will be saved on your main branch and reused across runs. If you keep the upstream default (e.g. `main`) but do most work on another branch, that other branch will never save cache and will always do cold builds.

---

## Scripts

Scripts under `.github/scripts/` are used by the workflows. They rely on repository defaults (e.g. `vars/`) when corresponding env/vars are not set.

| Script | Purpose |
|--------|---------|
| **calculate-version.sh** | Derives semantic version from last tag and commits (conventional commits); writes `version`, `base_tag`, `commit_count` to `GITHUB_OUTPUT`. |
| **binaries_list.sh** | Lists what each binaries job builds, from `TARGETS` and `BINARIES`. Fails if a target is unknown or has no job in `ci.yml`. |
| **docker_validate-binaries.sh** | Validates that Docker image configs have required linux-musl binaries. |
| **docker_setup-build-matrix.sh** | Builds Docker build matrix from `DOCKER_IMAGES` (or default). |
| **image_mirror_list.sh** | Builds the image-mirror list from the `from`/`to` inputs, or from default + `.tofu-version` + JSON in `DOCKER_IMAGE_MIRROR`. |
| **image_mirror_copy.sh** | Copies the listed images to GHCR one at a time and writes a summary table. |

Tests for these scripts live in `.github/scripts_test/` (e.g. `test_calculate-version.sh`, `test_binaries_list.sh`).

---

## Variables and defaults

- **Repository / organization variables** (e.g. in GitHub Settings → Secrets and variables → Actions) can override defaults:
  - `TARGETS`, `BINARIES`, `DOCKER_IMAGES`. A target used in `BINARIES` also needs a job in `ci.yml`. `DOCKER_IMAGES` replaces the whole default list, so include `runner-fasttime` if you want that image.
  - **`IMAGE_MIRROR_REPOSITORY`** – Optional lowercase `owner/repo` of the GHCR mirror CI pulls from (default `infraweave-io/infraweave`). See **Which mirror is used** above.
  - **`DOCKER_IMAGE_MIRROR`** – Optional **JSON array** for `image_mirror.yml` only: merged into `.github/vars/default.image_mirror.json` by `image_mirror_list.sh` (details under **Image mirror** above). Integration tests use the **same name as an environment variable** with a different meaning (GHCR prefix); in this repo that env is set in `ci.yml` from `IMAGE_MIRROR_REPOSITORY`, not from this var.
  - `VERSION_STABLE`, `PYPI_PUBLISH`.
  - **`RELEASE_ASSETS`**: the files to attach to the GitHub release, as globs separated by spaces. Default: the CLI binaries and all wheels (`./binaries/cli-* ./wheels/*.whl`). The source distribution goes to PyPI only.
  - **`TEST_SHARDS`**, **`TEST_JOBS`**: integration-test sharding and parallelism (see **Integration-test shards** below).
  - **`RUNNERS`**, **`RUNNER_ARM64`**, **`RUNNER_AMD64`**: runners for the build and test jobs (see **Runners** below).
  - `PYTHON_WHEELS` and `RUNNER_DEFAULT` are no longer used; `setup` fails if one is still set.
- **Default JSON configs** under `.github/vars/`:
  - `default.targets.json` – Rust target of each platform, and whether it is built with `cross` (default) or natively.
  - `default.binaries.json`, `default.docker.json`, `default.image_mirror.json` – used when the corresponding vars are not set.

Workflows pass these vars into the scripts (see e.g. the `setup` job in `ci.yml` with `vars.TARGETS`, `vars.BINARIES`).

### OpenTofu version

`.tofu-version` in the repo root is the single source for the OpenTofu version. To upgrade, change it and run **Mirror Docker Images to GHCR** so the mirror has the new `opentofu:<version>` tag before CI needs it. It is read by:

- The `setup-tests` action – `setup-opentofu` in every job that runs tests, and the `INFRAWEAVE_TF_IMAGE` tag.
- `docker.yml` and `build_image.sh` – passed as `TOFU_VERSION` to `terraform_runner/bake.hcl`, which sets the build arg of `terraform_runner/Dockerfile.tofu.alpine` (the build fails if it is empty).
- `image_mirror_list.sh` – mirrors `ghcr.io/opentofu/opentofu:<version>`.

### Runners

Three repository variables move the jobs that compile or test to other runners, for example larger ones with more vCPU. The other jobs (`setup`, sdist, docs, images, release) are not affected.

- **`RUNNER_ARM64`**, **`RUNNER_AMD64`**: a runner label that replaces the default of that architecture.
- **`RUNNERS`**: a JSON object that sets the runner for one job, and wins over the two above. Keys:

| Key | Job | Default | Replaced by |
|-----|-----|---------|-------------|
| `lint` | `lint` | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `cargo-deny` | `cargo-deny`, `fasttime cargo-deny` | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `build-tests` | `build-tests` | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `unit-tests` | `unit` | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `integration-test` | `integration`, every provider and shard | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `e2e` | `e2e` | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `python-sdk` | `python-sdk`, every Python version | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `wheels:linux-arm64` | `arm64 wheel` | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `wheels:linux-amd64` | `amd64 wheel` | `ubuntu-latest` | `RUNNER_AMD64` |
| `binaries:linux-arm64-musl` | `arm64 binaries` | `ubuntu-latest` | `RUNNER_AMD64` |
| `binaries:linux-amd64-musl` | `amd64 binaries` | `ubuntu-latest` | `RUNNER_AMD64` |
| `fasttime:linux-arm64-musl` | `arm64 fasttime` | `ubuntu-24.04-arm` | `RUNNER_ARM64` |
| `fasttime:linux-amd64-musl` | `amd64 fasttime` | `ubuntu-latest` | `RUNNER_AMD64` |
| `binaries:macos-arm64`, `wheels:macos-arm64` | `macos binaries`, `macos wheel` | `macos-latest` | – |

Keys that match no job are ignored. Keep the architecture of the default:

- `build-tests` compiles the tests that `unit`, `integration`, `e2e` and `python-sdk` run, and the last two also use the arm64 binaries and wheels. They all need arm64.
- Each fasttime job runs the tests for its own architecture.
- Both Linux binaries jobs need x64, because the images `cross` builds in exist for x64 only.

Example: larger runners everywhere, but keep lint on a standard one:

```
RUNNER_ARM64 = my-arm64-8core
RUNNER_AMD64 = my-x64-8core
RUNNERS      = {"lint":"ubuntu-24.04-arm"}
```

The integration tests are tuned to the vCPU count (see **Integration-test shards** below). If the runners you choose have a different number of vCPU, set `TEST_JOBS` and `TEST_SHARDS` to match.

### Integration-test shards

The `integration` job runs every shard once per provider (aws, azure). By default it uses two shards (`operator-runner`, `stack-module`), which suits the 4-vCPU public runners. Runners with less CPU or disk can use more, smaller shards:

- **`TEST_SHARDS`**: a JSON array of `{ "name", "filter" }` that replaces the default shards. `filter` is a [nextest filterset](https://nexte.st/docs/filtersets/), and `name` shows up in the job name and the JUnit artifact name, so it must be unique.
  - Keep each test module (the old per-file binaries, e.g. `operator::`) in one shard. Each module seeds its shared fixture once per runner, so splitting a module repeats that work.
  - Together the filters must select every integration test exactly once. Make the last filter the complement of the others, so new modules land there.
  - The `python_sdk::` test is ignored by default, so the shards skip it; the `python-sdk` job runs it.
  - The end-to-end tests (the `e2e` test binary, see `E2E_FILTER` in `ci.yml`) run in the `e2e` job instead; the shards leave them out whatever their filters say.
- **`TEST_JOBS`**: overrides the nextest `-j` (default `4` per provider). Use one job per vCPU.

Example with four shards, balanced on serial test time per module from a CI run (stack ~590s, infra without deprecation ~455s, module ~350s, deprecation ~290s, runner ~255s, cli_http ~230s, operator ~175s, the rest ~20s). That gives about 660s / 590s / 455s / 660s per shard:

```json
[
  {"name":"operator-runner-cli","filter":"package(integration-tests) & (test(/^operator::/) | test(/^runner::/) | test(/^runner_oci::/) | test(/^cli_http::/))"},
  {"name":"stack","filter":"package(integration-tests) & test(/^stack::/)"},
  {"name":"infra","filter":"package(integration-tests) & test(/^infra::/) - test(/deprecation/)"},
  {"name":"module-misc","filter":"package(integration-tests) - (test(/^operator::/) | test(/^runner::/) | test(/^runner_oci::/) | test(/^cli_http::/) | test(/^stack::/) | (test(/^infra::/) - test(/deprecation/)))"}
]
```

To check that a split covers every test exactly once, run `cargo nextest list -p integration-tests -E '<filter>' --message-format oneline` for each filter and compare the combined list with the unfiltered one.

---

## Fork setup

To run the same CI and (optionally) release flow on **your** fork with **your** default branch (e.g. `main` or `master`), do the following.

### 1. Add triggers for your branch

**Option A – Same branch name (`main`)**  
Use the trigger files as they are. Disable the ones you don't want in the Actions UI.

**Option B – Different branch name (e.g. `master` or `trunk`)**  
Add a workflow that triggers on your branch and calls the same reusable workflows, e.g. `.github/workflows/ci_fork.yml`:

```yaml
name: CI (fork)

on:
  push:
    branches: [master]   # or your default branch
  pull_request:
    branches: [master]
  workflow_dispatch:
    inputs:
      mode:
        description: "Run mode"
        required: true
        type: choice
        options:
          - build
          - pre-release
          - release
        default: build

permissions: {}

jobs:
  ci:
    name: CI
    permissions:
      contents: read
      packages: write
      actions: read
      id-token: write
      attestations: write
      pull-requests: write
    uses: ./.github/workflows/ci.yml
    with:
      release_branch: master   # must match the branch above
      mode: ${{ inputs.mode || 'build' }}
      macos: ${{ github.event_name != 'pull_request' }}

  release:
    name: Release
    needs: ci
    if: ${{ github.ref == 'refs/heads/master' && (inputs.mode == 'release' || inputs.mode == 'pre-release') }}
    permissions:
      contents: write
      id-token: write
      attestations: write
      pages: write
    uses: ./.github/workflows/release.yml
    with:
      base_tag: ${{ needs.ci.outputs.base_tag }}
      version: ${{ needs.ci.outputs.version }}
      release: true
      pre_release: ${{ inputs.mode == 'pre-release' }}
```

Replace `master` with your actual default branch everywhere (in `on.push.branches`, `on.pull_request.branches`, `release_branch`, and `if`).

### 2. Customize behavior (optional)

- **No releases from the fork**  
  Don’t run with mode `release` / `pre-release`, or remove/disable the `release` job in your fork’s workflow. You can still use `build` and `pre-release` for testing.

- **Release but no PyPI**  
  In the fork’s repo variables, either leave `PYPI_PUBLISH` unset or set it to something other than `'true'`. The release job will create the GitHub Release but skip PyPI (see `release.yml`).

- **Different targets/images**  
  Set repository variables `TARGETS`, `BINARIES`, `DOCKER_IMAGES`, or change the JSON files under `.github/vars/` in your fork. Scripts will pick them up as documented above. For another platform or other wheels, change the jobs in `ci.yml`.

- **Version calculation**  
  `calculate-version.sh` uses `release_branch` to decide release vs dev versions. Passing your default branch as `release_branch` (as in the example) keeps behavior consistent.

### 3. Summary

| Goal | Action |
|------|--------|
| Run CI on fork’s default branch | Use the trigger files if the branch is `main`, else add a workflow like `ci_fork.yml` with your branch. |
| Use same builds/tests/release flow | Call `ci.yml` with `release_branch` set to your default branch. |
| Have cache saved on your main branch | Set your development/release branch as the repo’s **default branch** (Settings → General → Default branch). See [Caching](#caching). |
| Disable publishing | Avoid `release`/`pre-release` mode or set `PYPI_PUBLISH != true`. |
| Customize targets/images | Set vars or edit `.github/vars/*.json` in the fork. |

No changes to the reusable workflows (`ci.yml`, `release.yml`, etc.) or scripts are required for a typical fork; only the triggers (and optionally repo variables) need to reflect your branch and preferences.
