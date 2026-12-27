# fasttime

Runs a command and shortens the timed waits of selected Terraform providers among
its processes, for running `tofu` against a local emulator such as floci. See
[src/main.rs](src/main.rs) for how it works and what it reads.

```sh
INFRAWEAVE_LOCAL_SPEEDUP=aws=10 fasttime tofu apply
```

The runner image comes with and without it: `runner:<version>-fasttime` has it, and
`infraweave local up --speedup` uses that one; `runner:<version>` doesn't. It is its own
crate, outside the workspace, and builds for Linux amd64 and arm64, and for macOS.

On macOS it needs `libfasttime_preload.dylib`, which `cargo build` makes, next to the
binary. It speeds up providers that `tofu` starts directly: macOS drops the library in
its own programs, so not through a `tofu` that is a shell script, and in binaries signed
with the hardened runtime. Those run at normal speed.

## Tests

On macOS, run `cargo build --release --locked`, which makes the library, and then
`cargo test --release --locked`.

The Linux tests trace processes, so they run in a Linux container, as non-root and under
Docker's default seccomp profile, the same way the runner does. From the repository root:

```sh
docker run --rm -u "$(id -u):$(id -g)" -e CARGO_HOME=/tmp/cargo -e CARGO_TARGET_DIR=/tmp/target \
  -v "$PWD/terraform_runner/fasttime:/src:ro" -w /src rust:1.99.1-alpine cargo test --release --locked
```

CI runs them on Linux amd64 and arm64, natively and against musl, and builds the static musl
binaries there (`.github/actions/build-fasttime`), which the image and the end-to-end tests use.
To build the image yourself, run `./build_image.sh runner-fasttime linux/arm64`.
