# The image that runs the repository checks with the lowest supported php, not thread-safe (NTS), and builds the
# release binaries, on x86_64 and aarch64. scripts/in-image.sh builds it (the build context is ci/) and runs a command
# inside it.

# php:8.5-cli (8.5.13-cli-trixie). The digest is the multi-platform index, so the same line works on both CPUs.
# Dependabot keeps this image within PHP 8.5 (.github/dependabot.yml): the job checks the lowest supported php.
FROM php:8.5-cli@sha256:e33c9c494e41d56e18c4e9609b98dbdeac68682916cd7d2917582492a6e15618

# The tests fork workers with pcntl, run git for --since, and send signals with kill (procps).
# docker-php-ext-install builds pcntl from the PHP source inside the image.
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends git procps; \
    rm -rf /var/lib/apt/lists/*; \
    docker-php-ext-install pcntl

ARG RUST_TOOLCHAIN
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
COPY rust.sh /usr/local/lib/ptest-ci/rust.sh
RUN sh /usr/local/lib/ptest-ci/rust.sh "$RUST_TOOLCHAIN"
