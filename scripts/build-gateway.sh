#!/bin/sh
# The gateway build: static aarch64 (musl) server and CLI, the web page.
#
# Output (what deploy/ansible/roles/speedtest_gateway installs):
#   target/gateway/entropy-speedtestd
#   target/gateway/entropy-speedtest
#   target/gateway/web/            (index.html at its root)
#
# Cargo's build directory defaults to /tmp/speedtest-target (CARGO_TARGET_DIR
# overrides); `scripts/build-gateway.sh clean` removes it.
#
# On an aarch64 Linux host this is a native build. Elsewhere, install the
# aarch64-unknown-linux-musl target and a C compiler for it (ring, in the
# CLI's TLS stack, has C parts): set CC_aarch64_unknown_linux_musl.
set -eu
here="$(cd "$(dirname "$0")/.." && pwd)"
out="$here/target/gateway"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/speedtest-target}"
target=aarch64-unknown-linux-musl

if [ "${1:-}" = "clean" ]; then
  rm -rf "${CARGO_TARGET_DIR:?}"
  exit 0
fi

if [ "$(uname -m)" = aarch64 ] && [ -z "${CC_aarch64_unknown_linux_musl:-}" ]; then
  export CC_aarch64_unknown_linux_musl=cc
fi

mkdir -p "$out"
(cd "$here" && cargo build --release --locked --target "$target" -p entropy-speedtestd -p entropy-speedtest)
cp "$CARGO_TARGET_DIR/$target/release/entropy-speedtestd" "$CARGO_TARGET_DIR/$target/release/entropy-speedtest" "$out/"
file "$out/entropy-speedtestd" "$out/entropy-speedtest"
ls -l "$out/entropy-speedtestd" "$out/entropy-speedtest"

rm -rf "${out:?}/web"
"$here/scripts/build-web.sh" "$out/web"
test -f "$out/web/index.html"
echo "web: $out/web"
