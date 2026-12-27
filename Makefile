.PHONY: integration-tests e2e-tests build-images python-sdk-integration-test telemetry-integration-test # Always run, disregard if files have been updated or not

generate-cli-docs:
	@echo "Generating CLI documentation..."
	@PROVIDER=none cargo run --bin cli --quiet -- generate-docs > docs/cli-reference.md
	@echo "CLI documentation generated at docs/cli-reference.md"

build-operator:
	./build_image.sh operator linux/arm64

build-check:
	@echo "Building with warnings as errors..."
	RUSTFLAGS="-D warnings" cargo build --all-targets

deny:
	cargo deny check

unit-tests: build-check
	cargo test --workspace --exclude integration-tests

integration-tests: aws-integration-tests azure-integration-tests

# Tests own their emulators (floci/floci-az), so they run in parallel via nextest.
JOBS ?= 8
# The end-to-end tests (e2e-tests) are the integration-tests crate's e2e
# binary; the integration targets leave them out.
E2E := binary(e2e)
E2E_EXCLUDED := not $(E2E)
# Provider binaries downloaded by the tests, kept between runs.
DOWNLOAD_CACHE ?= $(CURDIR)/target/download-cache
# Providers downloaded by terraform in the runner tests, kept between runs.
TF_PLUGIN_CACHE ?= $(CURDIR)/target/tf-plugin-cache
# testcontainers and bollard ignore `docker context`; hand them the active one.
ifndef DOCKER_HOST
DOCKER_HOST := $(shell docker context inspect --format '{{ .Endpoints.docker.Host }}' 2>/dev/null)
endif
ifneq ($(DOCKER_HOST),)
export DOCKER_HOST
endif

# For all tests:     make aws-integration-tests
# For specific test: make aws-integration-tests test=stack::stack_tests::test_stack_multiline_policy_with_reference
aws-integration-tests:
	@echo "Running AWS integration tests..."
	@mkdir -p $(DOWNLOAD_CACHE) $(TF_PLUGIN_CACHE)
	PROVIDER=aws \
	INFRAWEAVE_ENV=dev \
	INFRAWEAVE_API_FUNCTION=function \
	AWS_ACCESS_KEY_ID=dummy \
	AWS_SECRET_ACCESS_KEY=dummy \
 	AWS_REGION=us-west-2 \
	TEST_MODE=true \
	CONCURRENCY_LIMIT=1 \
	INFRAWEAVE_DOWNLOAD_CACHE_DIR=$(DOWNLOAD_CACHE) \
	TF_PLUGIN_CACHE_DIR=$(TF_PLUGIN_CACHE) \
	cargo nextest run -p integration-tests -j $(JOBS) -E '$(E2E_EXCLUDED)' $(test) $(if $(test),--no-capture,)

# End-to-end: InfraWeave's own Terraform (terraform/aws) installed into floci
# with IAM enforcement on, and tested through what it sets up. Needs Docker,
# OpenTofu, cross and DNS (floci's localhost.floci.io name).
# For specific tests: make e2e-tests test=http::
e2e-tests:
	@echo "Running end-to-end tests..."
	@mkdir -p $(TF_PLUGIN_CACHE)
	PROVIDER=aws \
	TF_PLUGIN_CACHE_DIR=$(TF_PLUGIN_CACHE) \
	cargo nextest run -p integration-tests -j $(JOBS) -E '$(E2E)' $(test) $(if $(test),--no-capture,)

azure-integration-tests:
	@echo "Running Azure integration tests..."
	@mkdir -p $(DOWNLOAD_CACHE) $(TF_PLUGIN_CACHE)
	PROVIDER=azure \
	INFRAWEAVE_ENV=dev \
	INFRAWEAVE_API_FUNCTION=function \
	AZURE_CLIENT_ID=dummy \
	AZURE_CLIENT_SECRET=dummy \
	AZURE_TENANT_ID=dummy \
	REGION=westus2 \
	TEST_MODE=true \
	CONCURRENCY_LIMIT=1 \
	INFRAWEAVE_DOWNLOAD_CACHE_DIR=$(DOWNLOAD_CACHE) \
	TF_PLUGIN_CACHE_DIR=$(TF_PLUGIN_CACHE) \
	cargo nextest run -p integration-tests -j $(JOBS) -E '$(E2E_EXCLUDED)' $(test) $(if $(test),--no-capture,)

# Python to build the wheel for and run the SDK test on. Releases have 3.11 to 3.13.
PY ?= 3.11
PY_WHEELS := $(CURDIR)/target/py-wheels

# Builds the infraweave wheel for this machine, then runs pytest with it against
# a local backend (floci via testcontainers, seeded with a provider + module).
# Requires Docker and uv (https://docs.astral.sh/uv/), which downloads Python.
# maturin: the version CI uses (.github/workflows/wheels-maturin-action.yml).
# For another Python: make python-sdk-integration-test PY=3.13
python-sdk-integration-test:
	@echo "Running Python SDK integration test (wheel against local backend, Python $(PY))..."
	rm -rf $(PY_WHEELS)
	uv python install $(PY)
	uvx maturin@1.11.5 build --locked --interpreter "$$(uv python find --no-project $(PY))" --manifest-path infraweave_py/Cargo.toml --out $(PY_WHEELS)
	INFRAWEAVE_PY_WHEEL_DIR=$(PY_WHEELS) \
	INFRAWEAVE_PY_VERSION=$(PY) \
	cargo test -p integration-tests --test it -- python_sdk:: --ignored --nocapture --test-threads=1

# Self-contained: starts Jaeger via testcontainers, exports spans through the
# real env_common::telemetry path, and asserts they arrive on the trace context
# that was propagated in. The second suite covers the exit path the deployed
# services rely on: shutdown alone must export the root span.
# Requires only Docker (no cloud credentials).
telemetry-integration-test:
	@echo "Running telemetry integration test (OTLP spans -> Jaeger)..."
	# Separate runs: each suite installs global OpenTelemetry state.
	cargo test -p integration-tests --test it -- telemetry:: --nocapture --test-threads=1
	cargo test -p integration-tests --test it -- telemetry_shutdown:: --nocapture --test-threads=1

test: unit-tests integration-tests e2e-tests

clear-docker:
	@echo "Clearing Docker images..."
	@docker stop $$(docker ps -q) && docker rm $$(docker ps -aq) || true
