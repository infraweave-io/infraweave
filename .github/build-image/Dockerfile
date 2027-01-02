# Everything needed to build the Linux binaries, for CI and local use. The image
# builds static musl binaries for its own architecture. How it is published and
# updated: "Build image" in .github/CI.md.
#
#   docker build -t infraweave-build --build-arg RUST_VERSION=<channel in rust-toolchain.toml> .github/build-image
FROM docker.io/library/ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd

# Only C is compiled, so no build-essential: it adds a C++ compiler. perl and make
# build the vendored OpenSSL, git and zstd are for the checkout and cache actions.
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        ca-certificates curl gcc git libc6-dev make musl-tools perl zstd \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt/* /var/log/* /usr/share/doc/* /usr/share/man/*

ARG RUST_VERSION
ARG RUSTUP_VERSION=1.29.4
# RUSTUP_TOOLCHAIN: the components in rust-toolchain.toml are for developers, and
# rustup would otherwise install them on the first cargo call.
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
    RUSTUP_TOOLCHAIN=${RUST_VERSION}
# A layer of its own: a new Rust version then leaves the packages layer as it is.
# lld comes with Rust; Ubuntu's would add another copy of LLVM. ld.lld looks it up
# on every call, so that it also works with a Rust version installed later.
RUN set -eu; \
    case "$(uname -m)" in \
        aarch64) sha=62688ed6e38d7331725d3d7d6029811188350be85d74f07f6edf22929a8a9125 ;; \
        x86_64) sha=dd881cd289f588cae10e098b675fe77e2dc66cba7246a2ef2381f33a0f363c13 ;; \
        *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;; \
    esac; \
    : "${RUST_VERSION:?pass the channel from rust-toolchain.toml}"; \
    curl --proto '=https' --tlsv1.2 -sSfo /tmp/rustup-init \
        "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/$(uname -m)-unknown-linux-gnu/rustup-init"; \
    echo "$sha  /tmp/rustup-init" | sha256sum -c -; \
    chmod +x /tmp/rustup-init; \
    /tmp/rustup-init -y --no-modify-path --profile minimal \
        --default-toolchain "$RUST_VERSION" --target "$(uname -m)-unknown-linux-musl"; \
    printf '%s\n' '#!/bin/sh' \
        'exec "$(rustc --print sysroot)/lib/rustlib/$(uname -m)-unknown-linux-gnu/bin/gcc-ld/ld.lld" "$@"' \
        > /usr/local/bin/ld.lld; \
    chmod +x /usr/local/bin/ld.lld; \
    ld.lld --version; \
    sysroot=$(rustc --print sysroot); \
    rm -rf /tmp/rustup-init "$sysroot/share/doc" "$sysroot/share/man"

# The cc crate looks for <arch>-linux-musl-gcc, which musl-tools does not ship
# for arm64. Only the variables of the target being built have an effect.
ENV CC_aarch64_unknown_linux_musl=musl-gcc \
    CC_x86_64_unknown_linux_musl=musl-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-Clink-arg=-fuse-ld=lld \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-Clink-arg=-fuse-ld=lld \
    K8S_OPENAPI_ENABLED_VERSION=v1.33

# For cache keys: C code compiled in one image should not be reused in another.
ARG BUILD_IMAGE_TAG=local
ENV BUILD_IMAGE_TAG=${BUILD_IMAGE_TAG}

WORKDIR /work

# Not root by default. Local builds run it as the calling user, who owns the
# workspace. A job container needs --user root: the runner's files belong to a
# user that the image doesn't know.
USER nobody
