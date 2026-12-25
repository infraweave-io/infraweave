# GitHub Actions: Workflows, Scripts & Fork Setup

This document describes the CI/CD layout under `.github/`, how workflows and scripts fit together, and how to customize and run the same pipeline on a fork (e.g. on your own default branch).

---

## Workflows

### Entry-point workflow: `ci_main.yml` and its triggers

**CI (main)** (`ci_main.yml`) is the main entry point for this repository. It is a reusable workflow with the inputs `mode` (`build`, `pre-release` or `release`) and `profile`, and no event triggers of its own. Each trigger is a small workflow that calls it, so each one can be disabled in the Actions UI or filtered on its own:

| File | Workflow | Runs on |
|------|----------|---------|
| `ci_main_on_pr.yml` | **CI (main) on PR** | Pull requests to `main` (`mode: build`) |
| `ci_main_on_push.yml` | **CI (main) on push** | Pushes to `main` (`mode: build`) |
| `ci_main_on_dispatch.yml` | **CI (main) manual** | `workflow_dispatch` with a mode: `build`, `pre-release`, or `release`, and optionally a [profile](#platforms-and-profiles) for `build` |

On pull requests, drafts are skipped (CI and **Ok to Auto-merge** report as skipped) and marking one ready for review runs it. A newer run for the same pull request cancels the one in progress. **Ok to Auto-merge** lives in `ci_main_on_pr.yml`.

`ci_main.yml` does three things:

1. **Run CI** – Calls the reusable `ci.yml` workflow with:
   - `release_branch: main`
   - `release` / `pre_release` according to the chosen mode
2. **Docs** – Calls `docs.yml`; it deploys to GitHub Pages only for a `release` run on `main`.
3. **Release** (only on `main` when mode is `release` or `pre-release`) – Calls `release.yml` to create the GitHub release and optionally publish to PyPI.

So for **this** repo, “the main branch” is `main`. In a fork, you would add a similar entry-point workflow that uses **your** default branch (see [Fork setup](#fork-setup)).

### Reusable workflows (called by `ci.yml` or directly)

| Workflow | Purpose |
|----------|---------|
| **ci.yml** | Orchestrates: version calculation and plan → one leg per platform, lint, sdist → tagging Docker images. Accepts `release_branch`, `release`, `pre_release`. |
| **platform.yml** | One platform leg: binaries, wheel, tests, end-to-end tests and Docker images. See [Platforms and profiles](#platforms-and-profiles). |
| **calculate-version.yml** | Computes semantic version from tags and commits; outputs `version`, `base_tag`, `commit_count`. Uses `release_branch`. |
| **binaries.yml** | Builds the CLI binaries for one platform. |
| **lint.yml** | Runs fmt, clippy and cargo deny, once per run. |
| **build-tests.yml** | Compiles all tests into one nextest archive for one platform. |
| **test.yml** | Runs the unit tests from that archive, and calls `integration-test.yml` for aws and azure. |
| **integration-test.yml** | Runs the integration tests for one provider, in shards. |
| **e2e-test.yml** | Runs the end-to-end tests with the nextest archive from build-tests.yml and the binaries from binaries.yml. |
| **docker.yml** | Builds every Docker image for one platform and optionally uploads them, untagged. |
| **docker-publish.yml** | Combines the uploaded images into one index per image, tags and attests them. Builds nothing. |
| **wheels-maturin-action.yml** | Builds the Python wheels for one platform. |
| **sdist.yml** | Builds the Python source distribution, once per run. |
| **release.yml** | Creates GitHub Release, uploads binaries/wheels; optionally publishes wheels to PyPI. |

### Platforms and profiles

`ci.yml` has one leg per platform (os/arch): a job that calls `platform.yml`. Every leg has the same jobs, and what the profile doesn't select shows as skipped. A leg builds and tests on its own and never waits for another leg. Only tagging the images, the docs and the release wait for all of them.

```mermaid
flowchart LR
  plan[plan] --> arm & amd & mac
  subgraph arm["linux-arm64: build + test"]
    b1[binaries] --> e1[e2e]
    t1[build-tests] --> e1
    t1 --> u1["test: unit, integration aws, integration azure"]
    b1 --> d1["docker (uploads untagged)"]
    w1[wheel]
  end
  subgraph amd["linux-amd64: build only"]
    b2[binaries] --> d2["docker (uploads untagged)"]
    w2[wheel]
  end
  subgraph mac["macos-arm64: build only"]
    b3[binaries]
    w3[wheel]
  end
  arm & amd & mac --> fan{{all legs}}
  lint[lint] --> fan
  fan --> publish["docker-publish: index + tags (only when pushing)"]
  publish --> done((CI done))
  sdist[sdist] --> done
  done --> docs[docs] & release["release (release runs only)"]
```

By default a pull request runs only the linux-arm64 leg, and the other two are skipped.

The legs are fixed jobs, not a matrix, because GitHub draws everything inside a matrix as one block. The only matrices are the integration-test shards and the Docker images.

The `plan` job also looks up what every leg builds: runners, Rust targets, binaries and images. So the build workflows need no setup jobs, and a mistake in `PLATFORMS`, `CI_PROFILES` or `DOCKER_IMAGES` fails before anything is built. It also means they can't be started by hand: run **CI (main) manual** with a profile instead.

`build-tests` uploads the nextest archive together with the `cargo-nextest` binary that made it. The jobs that run tests use both and need no Rust toolchain. `e2e` starts once the binaries and the archive are ready, so it also runs when a unit or integration test fails.

**Profiles** (`.github/vars/default.ci_profiles.json`, or the repository variable **`CI_PROFILES`**) choose what runs when:

| Profile | Used for |
|---------|----------|
| `pr` | Pull requests |
| `release` | Runs with mode `release` or `pre-release` |
| `build` | Everything else: pushes, manual `build` runs |
| any other | Manual `build` runs that name it |

To run another profile by hand, start **CI (main) manual** in `build` mode and enter its name in `profile`. For example, `pr` runs what a pull request runs. You can add profiles of your own, such as `"amd64-e2e": {"linux-amd64": ["e2e"]}`. The `release` and `pre-release` modes ignore the input, so a release always builds everything.

A profile maps each platform to the test suites to run on it: `unit`, `integration` and `e2e`. An empty list builds the platform without testing it, and a platform that is not listed is skipped. For example, to also build linux-amd64 in pull requests:

```json
"pr": {
    "linux-arm64": ["unit", "integration", "e2e"],
    "linux-amd64": []
}
```

- A variable replaces the whole file, so `CI_PROFILES` must contain every profile you use.
- Every profile needs a Linux platform: the docs are built with the binaries and wheel of the first one listed.
- The `release` profile must select every platform in `PLATFORMS`, so a release never misses an artifact.
- The test suites have only been run on Linux.
- Rust caches are saved on the default branch only, so a platform that is missing from `build` always builds cold elsewhere.

**Platforms** (`.github/vars/default.platforms.json`, or the repository variable **`PLATFORMS`**) say what a platform consists of:

| Key | Meaning |
|-----|---------|
| `runner` | Runner with this os and architecture, for tests, Docker images, docs and the wheel (and the binaries, except on Linux) |
| `binaries` | Rust target of the binaries. Must be a musl target if there are images |
| `wheel` | Rust target of the Python wheel |
| `docker` | Docker platform, e.g. `linux/arm64`. Leave out if there are no images |

The rest follows from two rules in `ci_setup-plan.sh`:

- **Which binaries:** always `cli`, plus the `bin` of every image in `DOCKER_IMAGES` for that platform.
- **Cross-compiling:** Linux binaries are built with `cross` on `ubuntu-latest`. Everything else is built natively on the platform's runner.

`ci_setup-plan.sh` also checks `PLATFORMS` and `CI_PROFILES`, and fails the `plan` job on a mistake. The repository variables `TARGETS`, `BINARIES` and `PYTHON_WHEELS` are no longer used, and the job fails if one is still set.

To add a platform:

1. Add it to `PLATFORMS`, and to the profiles that should run it.
2. Copy one of the platform jobs in `ci.yml`, and add the new job to the `needs` of `docker-publish`.
3. Add its name to `LEGS` in `ci_setup-plan.sh`. Until then, a profile that selects it is an error.

### Docker images

Each platform leg builds its images natively (`docker.yml`), one platform per runner. When images are pushed, the leg uploads them **by digest, without a tag**. Once every leg and lint are green (on pull requests: finished), `docker-publish.yml` tags them:

| Tag | Content |
|-----|---------|
| `<image>:<version>` | Index of all platforms, with their SBOM and provenance |
| `<image>:<version>-arm64`, `-amd64` | The plain image of that platform, as found in the index. Lambda can't run an index, so it needs these |

A `+` in the version becomes `-` in the tag. On the release branch, a failed run never leaves a usable version behind, only untagged uploads.

| Run | Images are pushed | Example tag |
|-----|-------------------|-------------|
| Release, pre-release (on the release branch) | Always | `1.2.3`, `1.2.3-rc7` |
| Push to the release branch | If the repository variable **`PUSH_MAIN_IMAGE`** is `true` | `1.2.3-dev7-abc1234` |
| Pull request from the same repository | If the repository variable **`PUSH_PR_IMAGE`** is `true` | `1.2.3-dev7-pr42.abc1234` |
| Pull request from a fork, manual `build` run | Never | – |

- Runs that push nothing still build every image, as a check.
- **Pull request images are tagged even if tests or lint fail**, so you can try out a change that isn't finished. The run still fails. Each image is tagged on its own, if it was built for all platforms of the profile.
- Pull request images contain only the platforms of the `pr` profile (by default `linux-arm64`), and are not attested. All others are. Add `"linux-amd64": []` to `pr` if you need to run them on amd64.
- A pull request from a fork never pushes, because its token is read-only. To get images, open the pull request inside your fork, with `PUSH_PR_IMAGE` set there.
- Nothing removes old images. If you clean up GHCR yourself, don't delete all untagged versions: the SBOM and provenance inside every index are untagged.

### Image mirror: `image_mirror.yml`

#### Which mirror is used

CI pulls from the **public upstream mirror `ghcr.io/infraweave-io/infraweave`** by default, so a fork works without mirroring anything itself. The mirror is **pull only**: built images are always pushed to `ghcr.io/${{ github.repository }}`, and `image_mirror.yml` always copies into `ghcr.io/${{ github.repository }}`.

To use your own mirror instead (e.g. to try a new image before it is in upstream), run **Mirror Docker Images to GHCR** on your fork and set the repository variable **`IMAGE_MIRROR_REPOSITORY`** to your lowercase `owner/repo`. The host is always `ghcr.io`. `test.yml`, `e2e-test.yml` and `docker.yml` then pull from `ghcr.io/<IMAGE_MIRROR_REPOSITORY>`.

#### How it works in integration tests

Integration tests start several container images (floci, floci-az, Python for the Azure test API, k3s, Jaeger, OpenTofu, syft, the testcontainers ryuk reaper, the Rust base of the Python SDK test runner). To avoid Docker Hub throttling, CI pulls those images from the GHCR mirror instead.

- **Environment variable:** `DOCKER_IMAGE_MIRROR` must be a **registry prefix only** (no JSON), for example `ghcr.io/owner/repo`. `.github/workflows/test.yml` sets it to `ghcr.io/<IMAGE_MIRROR_REPOSITORY>` (default `ghcr.io/infraweave-io/infraweave`). For local runs, export the same shape if you want mirrored pulls.
- **Code:** `integration-tests/src/scaffold.rs` defines a helper `get_image_name(original_image, tag)`.
  - If `DOCKER_IMAGE_MIRROR` is unset or empty, it returns `(original_image, tag)` unchanged (upstream image references).
  - If it is set, it matches `original_image` against a fixed list of upstream names (for example `floci/floci`, `rancher/k3s`) and maps each to a **short mirror basename** (for example `floci`, `k3s`). That basename must match the image part of the `to` field in `.github/vars/default.image_mirror.json` (e.g. `to: "floci:2.5.0"` → basename `floci`). It then returns `(format!("{prefix}/{basename}"), tag)`.
  - Any upstream image **not** handled in that `match` is left as the original reference even when the prefix is set, so new services need an explicit mapping in code.
- **OpenTofu:** module/stack publishes run the OpenTofu image for the provider lock (`utils/src/terraform.rs`), overridable with `INFRAWEAVE_TF_IMAGE`. `test.yml` and `integration-test.yml` set it to `<DOCKER_IMAGE_MIRROR>/opentofu:<version>`, with the version read from `.tofu-version` (see **OpenTofu version** below).
- **syft:** module/stack builds with `--generate-sbom` run `anchore/syft:v1.44.0` to produce the providers SBOM (`utils/src/terraform.rs`), overridable with `INFRAWEAVE_SYFT_IMAGE`. `test.yml` and `integration-test.yml` set it to the mirror's `syft:v1.44.0`.
- **Private mirrors:** testcontainers reads the `docker login` credentials itself. The pulls that go through bollard directly (the OpenTofu and syft images, and the Python base image of the Azure test API that is pulled before the testcontainers BuildKit build) use `env_utils::pull_image`, which reads the same credentials from the docker config (`$DOCKER_CONFIG` or `~/.docker/config.json`). `test.yml` logs in to GHCR before the tests, so private GHCR packages work as long as the repository has read access to them.

#### Base images in Docker builds

The Dockerfiles take their base images as build args that default to the upstream image (`ALPINE_IMAGE`, `DISTROLESS_IMAGE`, `LAMBDA_ADAPTER_IMAGE`, `RUST_IMAGE`). Each `*/bake.hcl` has an `IMAGE_MIRROR` variable: when it is set, the args point at `<IMAGE_MIRROR>/<to>`; when empty (the default, e.g. local `build_image.sh` runs), the Dockerfile defaults are used. `docker.yml` sets `IMAGE_MIRROR` to `ghcr.io/<IMAGE_MIRROR_REPOSITORY>`. The Python SDK test passes `RUST_IMAGE` from `get_image_name`. `internal-api/Dockerfile.azure.debian` is not built by any bake file, so its base image is neither mirrored nor a build arg.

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

### Documentation: `docs.yml`

**Build & Deploy Documentation** is called from `ci_main.yml` after CI. It builds the MkDocs site (Rust + Python, CLI reference, MkDocs Material).

- **On a `release` run on `main`:** Builds the site, uploads the artifact, and deploys to **GitHub Pages**.
- **On pull requests (to `main`):** Builds the site and uploads a **docs-preview** artifact (7-day retention); if the PR is from the same repo, it comments on the PR with instructions to download and view the preview.
- **Inputs:** the CLI binary, Python wheel and runner of the first Linux platform in the profile (see [Platforms and profiles](#platforms-and-profiles)). Nothing is compiled here.

---

## Caching

The Rust cache is configured so that **cache, if saved, is only saved (written) on the repository’s default branch**. All branches can **restore** cache; only the default branch **saves** it. This avoids filling the cache with many branch-specific entries and keeps cache keys stable.

- **Where this is used:** `save-if: ${{ github.ref == format('refs/heads/{0}', github.event.repository.default_branch) }}` (or equivalent) appears in:
  - **lint.yml**, **build-tests.yml**, **binaries.yml**, **wheels-maturin-action.yml** – Rust cache (`Swatinem/rust-cache`) only saves on the default branch.
  - **docker.yml** – `cache-binary` (the buildx binary) is enabled only on the default branch. Docker layers are not cached.

| Cache (`shared-key`) | Written and read by |
|----------------------|---------------------|
| `lint` | `lint.yml` lint |
| `cargo-deny-<version>` | `lint.yml` cargo-deny, mostly for the compiled tool |
| `test` | `build-tests.yml`, for every platform that runs tests |
| `deps-<rust target>` | `binaries.yml` |
| `wheels-<rust target>` | `wheels-maturin-action.yml` |

The runner's os and architecture, the Rust version and the dependencies are also part of the key, so platforms can share a `shared-key`. The jobs that run the tests use the nextest archive and need no Rust cache.

**Implication for forks:** If your fork uses a **different** branch as its development or release branch (e.g. `master` or `trunk`), you should **set that branch as the repository’s default branch** in GitHub (Settings → General → Default branch). Then cache will be saved on your main branch and reused across runs. If you keep the upstream default (e.g. `main`) but do most work on another branch, that other branch will never save cache and will always do cold builds.

---

## Scripts

Scripts under `.github/scripts/` are used by the workflows. They rely on repository defaults (e.g. `vars/`) when corresponding env/vars are not set.

| Script | Purpose |
|--------|---------|
| **calculate-version.sh** | Derives semantic version from last tag and commits (conventional commits); writes `version`, `base_tag`, `commit_count` to `GITHUB_OUTPUT`. |
| **ci_setup-plan.sh** | Turns a profile into the platform legs, from `PLATFORMS` and `CI_PROFILES`, and validates both. Looks up what each leg builds. |
| **docker_setup-build-matrix.sh** | Builds Docker build matrix from `DOCKER_IMAGES` (or default). |
| **docker_resolve-target.sh** | Finds the bake target and repository name of one image. |
| **docker_publish-index.sh** | Creates and checks one image's index and per-platform tags from the uploaded digests. |
| **image_mirror_list.sh** | Builds the image-mirror list from the `from`/`to` inputs, or from default + `.tofu-version` + JSON in `DOCKER_IMAGE_MIRROR`. |
| **image_mirror_copy.sh** | Copies the listed images to GHCR one at a time and writes a summary table. |

Tests for these scripts live in `.github/scripts_test/` (e.g. `test_calculate-version.sh`, `test_docker_setup-build-matrix.sh`). `test_ci_setup-plan.sh` checks the plan without any input; it needs only `jq`. `test_docker_resolve-target.sh` and `test_docker_publish-index.sh` run the same way and need Docker; the second one starts a temporary local registry.

---

## Variables and defaults

- **Repository / organization variables** (e.g. in GitHub Settings → Secrets and variables → Actions) can override defaults:
  - **`DOCKER_IMAGES`**: the Docker images, with the binary, bake file and platforms of each.
  - **`PLATFORMS`**, **`CI_PROFILES`**: what is built and what runs on which os/arch (see [Platforms and profiles](#platforms-and-profiles)).
  - **`IMAGE_MIRROR_REPOSITORY`** – Optional lowercase `owner/repo` of the GHCR mirror CI pulls from (default `infraweave-io/infraweave`). See **Which mirror is used** above.
  - **`DOCKER_IMAGE_MIRROR`** – Optional **JSON array** for `image_mirror.yml` only: merged into `.github/vars/default.image_mirror.json` by `image_mirror_list.sh` (details under **Image mirror** above). Integration tests use the **same name as an environment variable** with a different meaning (GHCR prefix); in this repo that env is set in `test.yml` from `IMAGE_MIRROR_REPOSITORY`, not from this var.
  - `VERSION_STABLE`, `RELEASE_ASSETS`, `PYPI_PUBLISH`.
  - **`PUSH_MAIN_IMAGE`**, **`PUSH_PR_IMAGE`**: push images from the release branch and from pull requests (see [Docker images](#docker-images)).
  - **`TEST_SHARDS`**, **`TEST_JOBS`**: integration-test sharding and parallelism in `integration-test.yml` (see **Integration-test shards** below).
  - **`RUNNER_DEFAULT`**, **`RUNNERS`**: runners for the build and test jobs (see **Runners** below).
- **Default JSON configs** under `.github/vars/`:
  - `default.platforms.json`, `default.ci_profiles.json`, `default.docker.json`, `default.image_mirror.json` – used when the corresponding vars are not set.

Workflows pass these vars into the scripts (see the `plan` job in `ci.yml`, with `vars.PLATFORMS`, `vars.DOCKER_IMAGES`).

### OpenTofu version

`.tofu-version` in the repo root is the single source for the OpenTofu version. To upgrade, change it and run **Mirror Docker Images to GHCR** so the mirror has the new `opentofu:<version>` tag before CI needs it. It is read by:

- `test.yml` and `integration-test.yml` – `setup-opentofu`, and the `INFRAWEAVE_TF_IMAGE` tag.
- `docker.yml` and `build_image.sh` – passed as `TOFU_VERSION` to `terraform_runner/bake.hcl`, which sets the build arg of `terraform_runner/Dockerfile.tofu.alpine` (the build fails if it is empty).
- `image_mirror_list.sh` – mirrors `ghcr.io/opentofu/opentofu:<version>`.

### Runners

The `build-tests.yml`, `test.yml`, `integration-test.yml` and `e2e-test.yml` jobs default to the platform's `runner` in `PLATFORMS`, and the `lint.yml` jobs to `ubuntu-24.04-arm`; the wheels build and the binaries build use the platform's `runner` too, except for Linux binaries, which use `ubuntu-latest`. Two repository variables switch the jobs that build or run tests to other runners, for example larger runners with more vCPU. Light jobs (`ubuntu-slim`, docs, sdist, release, the Docker packaging jobs) are not affected.

- **`RUNNER_DEFAULT`**: a runner label that replaces the default on every `lint.yml`, `build-tests.yml`, `test.yml`, `integration-test.yml` and `e2e-test.yml` job listed below, and `ubuntu-latest` for the binaries and wheels builds that use it. It never replaces their other runners, such as `macos-latest`.
- **`RUNNERS`**: a JSON object that sets the runner for one job. A key here wins over `RUNNER_DEFAULT`. Keys:

  | Key | Job |
  |-----|-----|
  | `lint` | `lint.yml` lint (fmt, clippy) |
  | `cargo-deny` | `lint.yml` cargo-deny |
  | `build-tests` | `build-tests.yml` build-tests (nextest archive) |
  | `unit-tests` | `test.yml` unit-tests |
  | `integration-test` | `integration-test.yml` integration-test (every provider and shard) |
  | `e2e` | `e2e-test.yml` e2e (the end-to-end tests) |
  | `binaries:<name>` | `binaries.yml` build for one platform. The name ends in `-musl` on Linux, e.g. `binaries:linux-amd64-musl` |
  | `wheels:<platform>` | `wheels-maturin-action.yml` build for one platform, e.g. `wheels:linux-amd64` |

  `build-tests`, `unit-tests`, `integration-test` and `e2e` also take a platform, e.g. `e2e:linux-arm64`, which wins over the plain key. Use that form when more than one platform runs tests: a plain key would put them all on the same runner.

  Keys that match no job are ignored.

Precedence: `RUNNERS[<job>:<platform>]`, `RUNNERS[<job>]`, then `RUNNER_DEFAULT` (for binaries and wheels, only where the default is `ubuntu-latest`), then the default (the platform's `runner` for `build-tests.yml`, `test.yml`, `integration-test.yml` and `e2e-test.yml`, `ubuntu-24.04-arm` for `lint.yml`, and as above for binaries and wheels).

`build-tests` compiles the test binaries that `unit-tests`, `integration-test` and `e2e` run, and `e2e` also uses the platform's binaries. So for one platform, all four must use runners with that platform's architecture. To test on another architecture, select its platform in `CI_PROFILES`; `e2e` fails if only the runner is changed.

Example: test pull requests on linux-amd64 with 4-vCPU x64 runners, but keep lint on a standard runner:

```
RUNNER_DEFAULT = ubuntu-latest-4core
RUNNERS        = {"lint":"ubuntu-latest"}
CI_PROFILES    = {"pr":{"linux-amd64":["unit","integration","e2e"]}, "build":{...}, "release":{...}}
```

`build` and `release` must then test on linux-amd64 as well, since `RUNNER_DEFAULT` applies to every run.

The integration tests are tuned to the vCPU count (see **Integration-test shards** below). If the runners you choose have a different number of vCPU, set `TEST_JOBS` and `TEST_SHARDS` to match.

### Integration-test shards

`integration-test.yml` runs every shard, once for aws and once for azure. By default it uses two shards (`operator-runner`, `stack-module`), which suits the 4-vCPU public runners. Runners with less CPU or disk can use more, smaller shards:

- **`TEST_SHARDS`**: a JSON array of `{ "name", "filter" }` that replaces the default shards. `filter` is a [nextest filterset](https://nexte.st/docs/filtersets/), and `name` shows up in the job name and the JUnit artifact name, so it must be unique.
  - Keep each test module (the old per-file binaries, e.g. `operator::`) in one shard. Each module seeds its shared fixture once per runner, so splitting a module repeats that work.
  - Together the filters must select every integration test exactly once. Make the last filter the complement of the others, so new modules land there.
  - The end-to-end tests (the `e2e` test binary, see `E2E_FILTER` in `integration-test.yml`) run in `e2e-test.yml` instead; the shards leave them out whatever their filters say.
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

`ci_main.yml` is tied to **this** repo’s `main`. In a fork, add a workflow that triggers on **your** default branch and calls the same reusable workflows with that branch name.

**Option A – Same branch name (`main`)**  
If your fork’s default branch is also `main`, you can keep using `ci_main.yml` and its trigger files as-is (they will run on your fork’s `main`). Disable the trigger files you don't want in the Actions UI.

**Option B – Different branch name (e.g. `master` or `trunk`)**  
Create a new file, e.g. `.github/workflows/ci_fork_main.yml`, modeled on `ci_main.yml` but with your branch and name:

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
      id-token: write
      attestations: write
    uses: ./.github/workflows/ci.yml
    with:
      release_branch: master   # must match the branch above
      release: ${{ inputs.mode == 'release' || inputs.mode == 'pre-release' }}
      pre_release: ${{ inputs.mode == 'pre-release' }}

  release:
    name: Release (${{ needs.run-ci.outputs.version }})
    needs: run-ci
    if: ${{ github.ref == 'refs/heads/master' && (inputs.mode == 'release' || inputs.mode == 'pre-release') }}
    permissions:
      contents: write
      id-token: write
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
  Don’t run with mode `release` / `pre-release`, or remove/disable the `release` job in your fork’s workflow. You can still use `build` and `pre-release` for testing.

- **Release but no PyPI**  
  In the fork’s repo variables, either leave `PYPI_PUBLISH` unset or set it to something other than `'true'`. The release job will create the GitHub Release but skip PyPI (see `release.yml`).

- **Different targets/images/wheels**  
  Set the repository variables `PLATFORMS`, `CI_PROFILES` and `DOCKER_IMAGES`, or change the JSON files under `.github/vars/` in your fork. Scripts will pick them up as documented above.

- **Version calculation**  
  `calculate-version.yml` and `calculate-version.sh` use `release_branch` to decide release vs dev versions. Passing your default branch as `release_branch` (as in the example) keeps behavior consistent.

### 3. Summary

| Goal | Action |
|------|--------|
| Run CI on fork’s default branch | Use `ci_main.yml` if branch is `main`, else add a `ci_fork_main.yml`-style workflow with your branch. |
| Use same builds/tests/release flow | Call `ci.yml` with `release_branch` set to your default branch. |
| Have cache saved on your main branch | Set your development/release branch as the repo’s **default branch** (Settings → General → Default branch). See [Caching](#caching). |
| Disable publishing | Avoid `release`/`pre-release` mode or set `PYPI_PUBLISH != true`. |
| Customize targets/images | Set vars or edit `.github/vars/*.json` in the fork. |

No changes to the reusable workflows (`ci.yml`, `release.yml`, etc.) or scripts are required for a typical fork; only the entry-point workflow (and optionally repo variables) need to reflect your branch and preferences.
