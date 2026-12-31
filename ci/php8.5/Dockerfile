# The image that runs the repository checks with the lowest supported php, not thread-safe (NTS), and builds the
# release binaries, on x86_64 and aarch64. scripts/in-image.sh builds it (the build context is ci/) and runs a command
# inside it.

# php-fpm, for the tests that send requests to it. The cli image has no php-fpm, and the fpm image has no php-cgi,
# which another test runs. The same release as the cli image below (8.5.14-fpm-trixie), on the same Debian.
FROM php:8.5-fpm@sha256:e4a0ce80fc551507e3cd4181d23bb29f6fcc7dd1e03421126abe57a5603320a2 AS fpm

# php:8.5-cli (8.5.14-cli-trixie). The digest is the multi-platform index, so the same line works on both CPUs.
# Dependabot keeps this image within PHP 8.5 (.github/dependabot.yml): the job checks the lowest supported php.
FROM php:8.5-cli@sha256:71fd4f9b2dfdc0d9398a8f5ee2318c71d94cbc5c21c4bb5f74e1d5e38732a807

# The tests fork workers with pcntl, run git for --since, and send signals with kill (procps).
# musl-tools has the C compiler for the musl target (CC_* below).
# docker-php-ext-install builds pcntl from the PHP source inside the image.
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends git musl-tools procps; \
    rm -rf /var/lib/apt/lists/*; \
    docker-php-ext-install pcntl

# The tests that start php-fpm run only where it is; in this image, skipping them fails the check.
COPY --from=fpm /usr/local/sbin/php-fpm /usr/local/sbin/php-fpm
RUN php-fpm -v
ENV PTEST_TEST_REQUIRE_PHP_FPM=1

ARG RUST_TOOLCHAIN
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH
COPY rust.sh /usr/local/lib/ptest-ci/rust.sh
RUN sh /usr/local/lib/ptest-ci/rust.sh "$RUST_TOOLCHAIN"

# The C compiler for the C code of the mimalloc crate, in builds for the musl target: a wrapper (musl-tools) that makes
# gcc use the headers of musl. Not plain gcc: it would compile against the headers of glibc, whose structs can have
# another layout than those of the musl that the binary is linked with, and the link would not fail.
ENV CC_x86_64_unknown_linux_musl=musl-gcc \
    CC_aarch64_unknown_linux_musl=musl-gcc
