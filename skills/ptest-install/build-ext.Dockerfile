# ptest の拡張(ext/ptest.c)を、PHP_IMAGE のイメージの php でビルドし、ptest.so だけを取り出す。
# ビルドに使う道具は、このビルドの中にだけ入れる。PHP_IMAGE のイメージそのものは変えない。
#
#   docker build -f build-ext.Dockerfile --build-arg PHP_IMAGE=<イメージ> \
#     --output type=local,dest=<プロジェクト>/.ptest/ext <ptest のリポジトリ>/ext
ARG PHP_IMAGE
FROM ${PHP_IMAGE} AS build
USER root
RUN if command -v apt-get >/dev/null; then \
        apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev; \
    elif command -v apk >/dev/null; then \
        apk add --no-cache gcc musl-dev; \
    else \
        echo "apt-get も apk も無いイメージです。gcc を入れる手順を足してください" >&2; exit 1; \
    fi
COPY ptest.c php_ptest.h /ptest-ext/
RUN cc -shared -fPIC -O2 -DCOMPILE_DL_PTEST=1 -DZEND_COMPILE_DL_EXT=1 \
        $(php-config --includes) -o /ptest-ext/ptest.so /ptest-ext/ptest.c \
    && php -d extension=/ptest-ext/ptest.so -r 'exit(extension_loaded("ptest") ? 0 : 1);'

FROM scratch
COPY --from=build /ptest-ext/ptest.so /ptest.so
