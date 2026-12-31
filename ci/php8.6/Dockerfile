# The image that runs the repository checks with the latest supported php, thread-safe (ZTS), on x86_64 and aarch64.
# scripts/in-image.sh --php 8.6 builds it (the build context is ci/) and runs a command inside it.

# php-fpm, for the tests that send requests to it. The cli image has no php-fpm, and the fpm image has no php-cgi,
# which another test runs. The same release as the cli image below (8.6.0-fpm-trixie, thread-safe), on the same Debian.
FROM php:8.6-fpm@sha256:cc26e15a96c62e9851b836c8f4ebf275092f6c0ae7205b0b768dbb281396b7e7 AS fpm

# php:8.6-cli (8.6.0-cli-trixie, thread-safe from PHP 8.6 on). The digest is the multi-platform index, so the same
# line works on both CPUs.
FROM php:8.6-cli@sha256:a0db6ef9e38b73a8f87ea30c1797bbb7425f4213488c98d43a25d989916b0a50

# The tests fork workers with pcntl, run git for --since, and send signals with kill (procps).
# musl-tools has the C compiler for the musl target (CC_* below).
# The PHP 8.6 image has no mbstring, which the test fixtures use; it needs the oniguruma headers to build.
# docker-php-ext-install builds pcntl and mbstring from the PHP source inside the image.
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends git musl-tools procps libonig-dev; \
    rm -rf /var/lib/apt/lists/*; \
    docker-php-ext-install pcntl mbstring

# parallel, which lets the tests start php threads (docs/spec/extension.md, スレッド). The image has neither pie nor
# pecl, so it is built from the release source, pinned by its SHA-256.
RUN set -eux; \
    mkdir /tmp/parallel; \
    cd /tmp/parallel; \
    curl -fsSLo parallel.tar.gz https://github.com/krakjoe/parallel/archive/refs/tags/v1.2.16.tar.gz; \
    echo "32235d93c3ade2a446f154a087a28e3c77ae8553892f8c2d14ce7058a7486f57  parallel.tar.gz" | sha256sum -c -; \
    tar -xzf parallel.tar.gz --strip-components=1; \
    phpize; \
    ./configure; \
    make -j"$(nproc)"; \
    make install; \
    cd /; \
    rm -rf /tmp/parallel; \
    docker-php-ext-enable parallel; \
    php -r 'exit(extension_loaded("parallel") && extension_loaded("mbstring") && PHP_ZTS ? 0 : 1);'

# The tests that start php threads run only where php has parallel; in this image, skipping them fails the check.
ENV PTEST_TEST_REQUIRE_PARALLEL=1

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
