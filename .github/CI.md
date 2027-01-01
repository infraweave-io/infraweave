# GitHub Actions: Workflows, Scripts & Fork Setup

This document describes the CI/CD layout under `.github/`, how workflows and scripts fit together, and how to customize and run the same pipeline on a fork (e.g. on your own default branch).

---

## Workflows

### Entry-point workflows: `ci_main_on_*.yml`

Each trigger for `main` has its own small workflow that calls the reusable `ci.yml` with `release_branch: main`, so each one can be disabled in the Actions UI or filtered on its own:

| File | Workflow | Runs on | macOS |
|------|----------|---------|-------|
| `ci_main_on_pr.yml` | **CI (main) on PR** | Pull requests to `main` | No |
| `ci_main_on_push.yml` | **CI (main) on push** | Pushes to `main` | Yes |
| `ci_main_on_dispatch.yml` | **CI (main) manual** | `workflow_dispatch` with a mode: `build`, `pre-release`, or `release` | Your choice (default yes); releases always |

On pull requests, drafts are skipped (CI and **Ok to Auto-merge** report as skipped) and marking one ready for review runs it. A newer run for the same pull request cancels the one in progress. **Ok to Auto-merge** lives in `ci_main_on_pr.yml` and passes only if no job in `ci.yml` failed or was cancelled.

Pull requests skip `macos-binaries` and `macos-wheel`, because macOS runners are often scarce. A change that breaks only macOS therefore shows up after the merge, as a failed run on `main`, and no release can go out until it is fixed. To check macOS before merging, run **CI (main) manual** on the branch with mode `build`.

A manual run sets `release` / `pre_release` for `ci.yml` according to the chosen mode. When the mode is `release` or `pre-release` and the run is on `main`, `ci_main_on_dispatch.yml` then calls `release.yml` to create the GitHub release, optionally publish to PyPI, and, for `release`, deploy the documentation to GitHub Pages. It is the only workflow that calls `release.yml`, so runs for pull requests and pushes get no write access to contents or Pages.

So for **this** repo, “the main branch” is `main`. In a fork, you would add a similar entry-point workflow that uses **your** default branch (see [Fork setup](#fork-setup)).

### Jobs in `ci.yml`

`ci.yml` takes the inputs `release_branch`, `release`, `pre_release`, and `macos` (default `true`; `false` skips the macOS jobs, except in a release or pre-release). It outputs `version` and `base_tag`.

```mermaid
flowchart LR
  setup --> arm64-binaries & amd64-binaries & macos-binaries
  setup --> arm64-wheel & amd64-wheel & macos-wheel & sdist
  setup --> images
  fasttime-cargo-deny --> arm64-fasttime & amd64-fasttime
  build-tests --> unit & integration & e2e & python-sdk
  arm64-binaries --> e2e & docs & images
  arm64-fasttime --> e2e & images
  arm64-wheel --> python-sdk & docs
  amd64-binaries & amd64-fasttime & cargo-deny --> images
  docs --> docs-comment
  lint
```

These are the job ids. GitHub shows the ones per platform with a space, e.g. `arm64 binaries`.

| Job | Purpose |
|-----|---------|
| `setup` | Calculates the semantic version from tags and commits, and lists the binaries to build with `binaries_list.sh` |
| `<platform>-binaries` | The binaries for `arm64` and `amd64` (Linux) and `macos`. Linux is built with `cross`, macOS natively |
| `<platform>-wheel`, `sdist` | The Python package: one wheel per Python version, and the source distribution |
| `fasttime-cargo-deny` | cargo-deny for `terraform_runner/fasttime`, which is outside the Cargo workspace and has its own `Cargo.lock` and `deny.toml` |
| `<platform>-fasttime` | Tests fasttime and builds it as a static musl binary, natively on each architecture |
| `lint` | fmt, clippy, `Cargo.lock` up to date |
| `cargo-deny` | Advisories, bans, licenses and sources of the Cargo workspace |
| `build-tests` | Compiles every test into one nextest archive, which the next four jobs run |
| `unit` | Unit tests, and the integration tests that don't need Docker |
| `integration` | Integration tests, per provider and shard |
| `e2e` | End-to-end tests on AWS, with the arm64 binaries and fasttime |
| `python-sdk` | Python SDK test on every Python version we release a wheel for, with the arm64 wheels |
| `images` | Calls `docker.yml` to build every image. Pushes them for a release or pre-release on the release branch, and for pull requests if the repository variable `PUSH_PR_IMAGE` is `true` |
| `docs`, `docs-comment` | The documentation preview, see [Documentation](#documentation) |

**The images don't wait for the tests.** They wait for both cargo-deny jobs, but a release or pre-release whose tests fail has already pushed and attested its versioned images. It goes no further: the GitHub release, PyPI and the documentation wait for every job in `ci.yml`.

When you change `ci.yml`:

- **Need only what you use.** Every extra entry in `needs` can delay the job.
- **No matrix over platforms.** A job that needs a matrix waits for all of it, macOS included. A matrix is fine where no job needs just one part of it, as for the integration shards, the Python versions and the images.
- **Share steps through the composite actions** in `.github/actions/`, not through more reusable workflows. A job can only wait for a whole workflow, not for one job in it.

### Other reusable workflows

| Workflow | Purpose |
|----------|---------|
| **docker.yml** | Builds the Docker images from the binaries, and with `push` pushes them, and attests them except on pull requests. The runner comes as `runner:<version>`, for production, and `runner:<version>-fasttime`, for `infraweave local up --speedup`. A manual run takes the binaries of an earlier CI run (`binaries_from`). |
| **release.yml** | Creates GitHub Release, uploads binaries/wheels; optionally publishes wheels to PyPI. For a full release, also builds the documentation and deploys it to GitHub Pages. |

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
- **OpenTofu:** module/stack publishes run the OpenTofu image for the provider lock (`utils/src/terraform.rs`), overridable with `INFRAWEAVE_TF_IMAGE`. The composite action `.github/actions/setup-tests`, which every job that runs the nextest archive uses, sets it to `<DOCKER_IMAGE_MIRROR>/opentofu:<version>`, with the version read from `.tofu-version` (see **OpenTofu version** below).
- **syft:** module/stack builds with `--generate-sbom` run `anchore/syft:v1.44.0` to produce the providers SBOM (`utils/src/terraform.rs`), overridable with `INFRAWEAVE_SYFT_IMAGE`. `setup-tests` sets it to the mirror's `syft:v1.44.0`.
- **Private mirrors:** testcontainers reads the `docker login` credentials itself. The pulls that go through bollard directly (the OpenTofu and syft images, and the Python base image of the Azure test API that is pulled before the testcontainers BuildKit build) use `env_utils::pull_image`, which reads the same credentials from the docker config (`$DOCKER_CONFIG` or `~/.docker/config.json`). `setup-tests` logs in to GHCR before the tests when its input `ghcr-login` is `"true"` (every job but `unit`, which pulls no images), so private GHCR packages work as long as the repository has read access to them.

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

The composite action `.github/actions/build-docs` builds the MkDocs site from the arm64 CLI binary and Python wheel built earlier in the same run. Two workflows use it:

- **`ci.yml`, on every run except a full release:** Builds the site and uploads a **docs-preview** artifact (7-day retention). If the run is for a PR from the same repo, it comments on the PR with instructions to download and view the preview.
- **`release.yml`, on a full `release`:** Builds the site after the GitHub release is created, because the changelog page is generated from the published releases, and deploys it to **GitHub Pages**. The changelog leaves out pre-releases, so a `pre-release` run doesn't deploy.

---

## Caching

Caching (the Rust cache, and the QEMU and Buildx downloads for the images) is configured so that **cache, if saved, is only saved (written) on the repository’s default branch**. All branches can **restore** cache; only the default branch **saves** it. This avoids filling the cache with many branch-specific entries and keeps cache keys stable.

- **Where this is used:** `save-if: ${{ github.ref == format('refs/heads/{0}', github.event.repository.default_branch) }}` (or equivalent) appears in:
  - **ci.yml**, and the actions **build-binaries**, **build-python** and **cargo-deny** it uses – Rust cache (`Swatinem/rust-cache`) only saves on the default branch.
  - **docker.yml** – `cache-image` and `cache-binary` are enabled only on the default branch. Docker layers are not cached.

**Implication for forks:** If your fork uses a **different** branch as its development or release branch (e.g. `master` or `trunk`), you should **set that branch as the repository’s default branch** in GitHub (Settings → General → Default branch). Then cache will be saved on your main branch and reused across runs. If you keep the upstream default (e.g. `main`) but do most work on another branch, that other branch will never save cache and will always do cold builds.

---

## Scripts

Scripts under `.github/scripts/` are used by the workflows. They rely on repository defaults (e.g. `vars/`) when corresponding env/vars are not set.

| Script | Purpose |
|--------|---------|
| **calculate-version.sh** | Derives semantic version from last tag and commits (conventional commits); writes `version`, `base_tag`, `commit_count` to `GITHUB_OUTPUT`. |
| **binaries_list.sh** | Lists what each binaries job in `ci.yml` builds, from `TARGETS` and `BINARIES`. Fails if a target is missing in `TARGETS`, has no job, or is needed by other jobs but has no binaries. |
| **docker_validate-binaries.sh** | Validates that Docker image configs have required linux-musl binaries. |
| **docker_setup-build-matrix.sh** | Builds Docker build matrix from `DOCKER_IMAGES` (or default). |
| **image_mirror_list.sh** | Builds the image-mirror list from the `from`/`to` inputs, or from default + `.tofu-version` + JSON in `DOCKER_IMAGE_MIRROR`. |
| **image_mirror_copy.sh** | Copies the listed images to GHCR one at a time and writes a summary table. |

Tests for these scripts live in `.github/scripts_test/` (e.g. `test_calculate-version.sh`, `test_binaries_list.sh`).

---

## Variables and defaults

- **Repository / organization variables** (e.g. in GitHub Settings → Secrets and variables → Actions) can override defaults:
  - `TARGETS`, `BINARIES`, `DOCKER_IMAGES`, etc. `DOCKER_IMAGES` replaces the whole default list, so include `runner-fasttime` if you want that image.
  - **`IMAGE_MIRROR_REPOSITORY`** – Optional lowercase `owner/repo` of the GHCR mirror CI pulls from (default `infraweave-io/infraweave`). See **Which mirror is used** above.
  - **`DOCKER_IMAGE_MIRROR`** – Optional **JSON array** for `image_mirror.yml` only: merged into `.github/vars/default.image_mirror.json` by `image_mirror_list.sh` (details under **Image mirror** above). Integration tests use the **same name as an environment variable** with a different meaning (GHCR prefix); in this repo that env is set in `ci.yml` from `IMAGE_MIRROR_REPOSITORY`, not from this var.
  - `VERSION_STABLE`, `RELEASE_ASSETS`, `PYPI_PUBLISH`.
  - **`PUSH_PR_IMAGE`**: `true` pushes the images of pull requests too, even if the tests fail.
  - **`TEST_SHARDS`**, **`TEST_JOBS`**: integration-test sharding and parallelism in `ci.yml` (see **Integration-test shards** below).
  - **`RUNNER_ARM64`**, **`RUNNER_AMD64`**, **`RUNNERS`**: runners for the build and test jobs (see **Runners** below). The first two replace `RUNNER_DEFAULT`.
  - `RUNNER_DEFAULT` and `PYTHON_WHEELS` are no longer used; the `setup` job in `ci.yml` fails if one is still set.
- **Default JSON configs** under `.github/vars/`:
  - `default.targets.json` – Rust targets, and whether `cross` builds them (e.g. linux-amd64-musl, macos-arm64).
  - `default.binaries.json`, `default.docker.json`, `default.image_mirror.json` – used when the corresponding vars are not set.

To build binaries for another platform, add it to `default.targets.json` and `default.binaries.json`, copy a binaries job in `ci.yml`, and add its target to `JOB_TARGETS` in `setup`. For wheels, copy a wheel job; it names its Rust target itself.

Workflows pass these vars into the scripts (see e.g. the `setup` job in `ci.yml` with `vars.TARGETS`, `vars.BINARIES`).

### OpenTofu version

`.tofu-version` in the repo root is the single source for the OpenTofu version. To upgrade, change it and run **Mirror Docker Images to GHCR** so the mirror has the new `opentofu:<version>` tag before CI needs it. It is read by:

- `.github/actions/setup-tests` – `setup-opentofu` in `unit`, `integration`, `e2e` and `python-sdk`, and the `INFRAWEAVE_TF_IMAGE` tag.
- `docker.yml` and `build_image.sh` – passed as `TOFU_VERSION` to `terraform_runner/bake.hcl`, which sets the build arg of `terraform_runner/Dockerfile.tofu.alpine` (the build fails if it is empty).
- `image_mirror_list.sh` – mirrors `ghcr.io/opentofu/opentofu:<version>`.

### Runners

The jobs below are in `ci.yml`. The test jobs and `fasttime-cargo-deny` default to `ubuntu-24.04-arm`; fasttime is tested and built on a runner of each target's architecture; the wheels are built on a runner of their own platform; the Linux binaries default to `ubuntu-latest` and the macOS ones to `macos-latest`. Three repository variables switch the jobs that build or run tests to other runners, for example larger runners with more vCPU. Light jobs (`ubuntu-slim`, `sdist`, docs, release, building the images) are not affected.

- **`RUNNER_ARM64`**: a runner label that replaces `ubuntu-24.04-arm`: on every test job listed below, on both cargo-deny jobs, `wheels:linux-arm64` and `fasttime:linux-arm64-musl`.
- **`RUNNER_AMD64`**: a runner label that replaces `ubuntu-latest`: on both Linux binaries jobs, `wheels:linux-amd64` and `fasttime:linux-amd64-musl`. Both Linux binaries jobs need x64, because the images `cross` builds in exist for x64 only.
- **`RUNNERS`**: a JSON object that sets the runner for one job. A key here wins over the two above. Keys:

  | Key | Job |
  |-----|-----|
  | `lint` | `lint` (fmt, clippy) |
  | `cargo-deny` | `cargo-deny` and `fasttime-cargo-deny` |
  | `build-tests` | `build-tests` (nextest archive) |
  | `unit-tests` | `unit` |
  | `integration-test` | `integration` (every provider and shard) |
  | `e2e` | `e2e` (the end-to-end tests) |
  | `python-sdk` | `python-sdk` (every Python version) |
  | `fasttime:<target>` | fasttime job (test and build) for `linux-arm64-musl` or `linux-amd64-musl`; keep the target's architecture, because the tests run natively |
  | `binaries:<target>` | binaries job for `linux-arm64-musl`, `linux-amd64-musl` or `macos-arm64` |
  | `wheels:<target>` | wheel job for `linux-arm64`, `linux-amd64` or `macos-arm64` |

  Keys that match no job are ignored.

Other runners, such as `macos-latest`, change only through `RUNNERS`.

Precedence: `RUNNERS[<key>]`, then `RUNNER_ARM64` or `RUNNER_AMD64` where the default is `ubuntu-24.04-arm` or `ubuntu-latest`, then the default (`ubuntu-24.04-arm` for the test jobs, cargo-deny, `wheels:linux-arm64` and `fasttime:linux-arm64-musl`; `ubuntu-latest` for the Linux binaries, `wheels:linux-amd64` and `fasttime:linux-amd64-musl`; `macos-latest` for the macOS binaries and wheels).

`build-tests` compiles the test binaries that `unit`, `integration`, `e2e` and `python-sdk` run. It uploads them as the `nextest-archive` artifact, together with the `cargo-nextest` binary, so the other four install no Rust toolchain. All five need arm64 runners, because `e2e` runs the arm64 binaries and `python-sdk` the arm64 wheels.

Example: larger runners everywhere, but keep lint on a standard one:

```
RUNNER_ARM64 = my-arm64-8core
RUNNER_AMD64 = my-x64-8core
RUNNERS      = {"lint":"ubuntu-24.04-arm"}
```

The integration tests are tuned to the vCPU count (see **Integration-test shards** below). If the runners you choose have a different number of vCPU, set `TEST_JOBS` and `TEST_SHARDS` to match.

### Integration-test shards

The `integration` job in `ci.yml` runs every shard once per provider (aws, azure). By default it uses two shards (`operator-runner`, `stack-module`), which suits the 4-vCPU public runners. Runners with less CPU or disk can use more, smaller shards:

- **`TEST_SHARDS`**: a JSON array of `{ "name", "filter" }` that replaces the default shards. `filter` is a [nextest filterset](https://nexte.st/docs/filtersets/), and `name` shows up in the job name and the JUnit artifact name, so it must be unique.
  - Keep each test module (the old per-file binaries, e.g. `operator::`) in one shard. Each module seeds its shared fixture once per runner, so splitting a module repeats that work.
  - Together the filters must select every integration test exactly once. Make the last filter the complement of the others, so new modules land there.
  - The end-to-end tests (the `e2e` test binary, see `E2E_FILTER` in `ci.yml`) run in the `e2e` job instead; the shards leave them out whatever their filters say.
  - The `python_sdk::` test is ignored by default, since it needs a built wheel, so the shards skip it; the `python-sdk` job runs it.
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

### 1. Add an entry-point workflow for your branch

The `ci_main_on_*.yml` workflows are tied to **this** repo’s `main`. In a fork, add a workflow that triggers on **your** default branch and calls the same reusable workflows with that branch name.

**Option A – Same branch name (`main`)**  
If your fork’s default branch is also `main`, you can keep using the `ci_main_on_*.yml` files as-is (they will run on your fork’s `main`). Disable the ones you don't want in the Actions UI.

**Option B – Different branch name (e.g. `master` or `trunk`)**  
Create a new file, e.g. `.github/workflows/ci_fork_main.yml`, which combines the `ci_main_on_*.yml` triggers in one workflow, with your branch and name:

```yaml
name: CI (fork main)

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

jobs:
  run-ci:
    name: Run CI (${{ inputs.mode || 'build' }})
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
      macos: ${{ github.event_name != 'pull_request' }}
      release: ${{ inputs.mode == 'release' || inputs.mode == 'pre-release' }}
      pre_release: ${{ inputs.mode == 'pre-release' }}

  release:
    name: Release (${{ needs.run-ci.outputs.version }})
    needs: run-ci
    if: ${{ github.ref == 'refs/heads/master' && (inputs.mode == 'release' || inputs.mode == 'pre-release') }}
    permissions:
      contents: write
      id-token: write
      attestations: write
      pages: write
    uses: ./.github/workflows/release.yml
    with:
      base_tag: ${{ needs.run-ci.outputs.base_tag }}
      version: ${{ needs.run-ci.outputs.version }}
      release: ${{ inputs.mode == 'release' || inputs.mode == 'pre-release' }}
      pre_release: ${{ inputs.mode == 'pre-release' }}
```

Replace `master` with your actual default branch everywhere (in `on.push.branches`, `on.pull_request.branches`, `release_branch`, and `if`). If your reusable workflows need repository secrets, add `secrets: inherit` to each `uses` job (same indentation as `with:`).

### 2. Customize behavior (optional)

- **No releases from the fork**  
  Don’t run with mode `release` / `pre-release`, or remove/disable the `release` job in your fork’s workflow. You can still use `build`, and the release modes on other branches: outside the release branch they create no release and push no images.

- **Release but no PyPI**  
  In the fork’s repo variables, either leave `PYPI_PUBLISH` unset or set it to something other than `'true'`. The release job will create the GitHub Release but skip PyPI (see `release.yml`).

- **Documentation**  
  A full `release` deploys the documentation to GitHub Pages, so set the Pages source to **GitHub Actions** (Settings → Pages). Without it, the docs deployment fails, but the GitHub Release is already created by then.

- **Different targets/images**  
  Set repository variables `TARGETS`, `BINARIES`, `DOCKER_IMAGES`, etc., or change the JSON files under `.github/vars/` in your fork. Scripts will pick them up as documented above.

- **Version calculation**  
  `ci.yml` and `calculate-version.sh` use `release_branch` to decide release vs dev versions. Passing your default branch as `release_branch` (as in the example) keeps behavior consistent.

### 3. Summary

| Goal | Action |
|------|--------|
| Run CI on fork’s default branch | Use the `ci_main_on_*.yml` workflows if branch is `main`, else add a `ci_fork_main.yml`-style workflow with your branch. |
| Use same builds/tests/release flow | Call `ci.yml` with `release_branch` set to your default branch. |
| Have cache saved on your main branch | Set your development/release branch as the repo’s **default branch** (Settings → General → Default branch). See [Caching](#caching). |
| Disable publishing | Avoid `release`/`pre-release` mode on the release branch. For PyPI only, leave `PYPI_PUBLISH` unset. |
| Customize targets/images | Set vars or edit `.github/vars/*.json` in the fork. |

No changes to the reusable workflows (`ci.yml`, `release.yml`, etc.) or scripts are required for a typical fork; only the entry-point workflow (and optionally repo variables) need to reflect your branch and preferences.
