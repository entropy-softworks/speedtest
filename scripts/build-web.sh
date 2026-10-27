#!/bin/sh
# Build the web page (web/) with trunk into a dist directory, then print the
# gzipped size of what a cold load fetches (.wasm + .js + .css).
#
#   scripts/build-web.sh [DIST]        default: web/dist
#
# Needs trunk, the wasm32-unknown-unknown target, and a plinth-web checkout
# beside this repository (../plinth-web; see web/README.md).
set -eu
here="$(cd "$(dirname "$0")/.." && pwd)"
dist="${1:-$here/web/dist}"
case "$dist" in /*) ;; *) dist="$PWD/$dist" ;; esac
test -d "$here/../plinth-web/crates/plinth-web" || {
  echo "build-web: needs plinth-web at $here/../plinth-web" >&2
  exit 1
}
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/speedtest-web-target}"
rm -rf "${dist:?}"
(cd "$here/web" && CARGO_INCREMENTAL=0 trunk build --release --dist "$dist")
test -f "$dist/index.html"
total=0
for f in "$dist"/*.wasm "$dist"/*.js "$dist"/*.css; do
  [ -f "$f" ] || continue
  n=$(gzip -9c "$f" | wc -c)
  total=$((total + n))
  printf '%8d B gz  %s\n' "$n" "$(basename "$f")"
done
printf '%8d B gz  total\n' "$total"
