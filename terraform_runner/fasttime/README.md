# fasttime

Runs a command and shortens the timed waits of selected Terraform providers among
its processes, for running `tofu` against a local emulator such as floci. See
[src/main.rs](src/main.rs) for how it works and what it reads.

```sh
INFRAWEAVE_LOCAL_SPEEDUP=aws=10 fasttime tofu apply
```

It is built into the runner image by `Dockerfile.fasttime.alpine`. It is its own
crate, outside the workspace, and only builds for Linux amd64 and arm64.

## Tests

The tests trace processes, so they run in a Linux container, as non-root and under
Docker's default seccomp profile, the same way the runner does. From the repository root:

```sh
docker run --rm -u "$(id -u):$(id -g)" -e CARGO_HOME=/tmp/cargo -e CARGO_TARGET_DIR=/tmp/target \
  -v "$PWD/terraform_runner/fasttime:/src:ro" -w /src rust:1.99.1-alpine cargo test --release --locked
```
