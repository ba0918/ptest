# The image that runs the repository checks and builds the release binaries, on x86_64 and aarch64.
# scripts/in-image.sh builds it and runs a command inside it.

# php:8.5-cli (8.5.13-cli-trixie). The digest is the multi-platform index, so the same line works on both CPUs.
FROM php:8.6-cli@sha256:9bc69093cdff73d2dcf12bc34f4c308b8496a27dc3e6a4d0c332877289c6bf13

# The tests fork workers with pcntl, run git for --since, and send signals with kill (procps).
# docker-php-ext-install builds pcntl from the PHP source inside the image.
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends git procps; \
    rm -rf /var/lib/apt/lists/*; \
    docker-php-ext-install pcntl

# The toolchain version comes from rust-toolchain.toml (scripts/in-image.sh passes it).
# rustup-init is pinned by version and SHA-256. The toolchain, its components and the musl target are pinned by the
# Rust release number only: a numbered release is never republished, and rustup checks every component against the
# SHA-256 sums in that release's manifest, so the number fixes what is installed.
ARG RUST_TOOLCHAIN
ARG RUSTUP_VERSION=1.29.3
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
RUN set -eux; \
    test -n "$RUST_TOOLCHAIN"; \
    arch="$(uname -m)"; \
    case "$arch" in \
      x86_64) sum=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;; \
      aarch64) sum=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;; \
      *) echo "unsupported CPU: $arch" >&2; exit 1 ;; \
    esac; \
    curl -fsSLo /tmp/rustup-init "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/${arch}-unknown-linux-gnu/rustup-init"; \
    echo "$sum  /tmp/rustup-init" | sha256sum -c -; \
    chmod +x /tmp/rustup-init; \
    /tmp/rustup-init -y --no-modify-path --profile minimal \
      --default-toolchain "$RUST_TOOLCHAIN" \
      --component rustfmt,clippy \
      --target "${arch}-unknown-linux-musl"; \
    rm /tmp/rustup-init; \
    chmod -R a+rX "$RUSTUP_HOME" "$CARGO_HOME"; \
    cargo --version
