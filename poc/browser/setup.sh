#!/bin/sh
# Run from poc/browser on Linux x86_64 with Node, PHP, Composer, php-config and ptest on PATH.
set -eu
npm ci --no-audit --no-fund
composer install --working-dir=livewire --no-plugins --no-scripts --no-interaction
if [ -z "${CHROME:-}" ]; then
    node_modules/.bin/playwright-core install chromium
fi
curl -fsSL https://github.com/lightpanda-io/browser/releases/download/1.0.10/lightpanda-x86_64-linux -o lightpanda
echo "72b2d02b9deddbd168e9aef5ee57636fd016585413d26f6d5846d48944343e82  lightpanda" | sha256sum -c -
chmod +x lightpanda
curl -fsSL https://github.com/h4ckf0r0day/obscura/releases/download/v0.2.9/obscura-x86_64-linux.tar.gz -o obscura.tar.gz
echo "c96b3997f6a9993b113d3f680d4c0799583dace51bc6329803b34d9ec9c71b25  obscura.tar.gz" | sha256sum -c -
tar xzf obscura.tar.gz obscura obscura-worker
cc -shared -fPIC -DCOMPILE_DL_PTEST=1 $(php-config --includes) ../../ext/ptest.c -o ptest.so
