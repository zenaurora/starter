#!/usr/bin/env bash
# Build the desktop helper from the checked-in source for app bundles and tests.
set -euo pipefail
cd "$(dirname "$0")/.."

root=$PWD
version='v0.1.1.3'
cache="target/concord/$version"
requested_arch="${1:-$(uname -m)}"
if [[ "$requested_arch" != arm64 && "$requested_arch" != aarch64 ]]; then
  echo "Unsupported Concord architecture: $requested_arch" >&2
  exit 1
fi
if [[ "$(uname -s)" != Darwin || "$(uname -m)" != arm64 ]]; then
  echo "Build Starter Concord on macOS with Apple Silicon." >&2
  exit 1
fi
arch=aarch64

mkdir -p "$cache"
staging=$(mktemp -d "$cache/.prepare.XXXXXX")
trap 'rm -rf "$staging"' EXIT

# Keep a stable Cargo workspace for incremental builds. Only the verified, freshly
# patched tree enters the source distribution. Never package a local build cache.
bash vendor/concord/unpack.sh "$staging/concord"
mkdir -p target/concord-src
rsync -rlpc --delete "$staging/concord/" target/concord-src/
(
  # Use Starter's active Rust toolchain without installing unrelated cross targets.
  if command -v rustup >/dev/null; then
    toolchain=$(rustup show active-toolchain)
    export RUSTUP_TOOLCHAIN="${toolchain%% *}"
  fi
  if ! command -v cmake >/dev/null && [[ -x target/concord-tools/bin/cmake ]]; then
    export PATH="$root/target/concord-tools/bin:$PATH"
  fi
  export CARGO_TARGET_DIR="$root/target/concord-build"
  bash target/concord-src/build-starter.sh
)
helper=target/concord-build/release/concord
if [[ "$(lipo -archs "$helper")" != arm64 ]]; then
  echo "Concord architecture mismatch, expected arm64." >&2
  exit 1
fi
install -m 755 "$helper" "$staging/starter-concord"
mv "$staging/starter-concord" "$cache/starter-concord-$arch"

fetch() {
  local url=$1 output=$2 expected=$3
  if [[ -f "$output" && "$(shasum -a 256 "$output" | cut -d' ' -f1)" == "$expected" ]]; then
    return
  fi
  curl --proto '=https' --proto-redir '=https' --http1.1 --fail --silent --show-error --location \
    --max-time 240 --retry 3 "$url" -o "$staging/download"
  echo "$expected  $staging/download" | shasum -a 256 --check --status
  mv "$staging/download" "$output"
}

# Use immutable MetaCubeX snapshots with the two SHA-256 digests from
# the 2026-12-30 release. Concord can read these directly, even offline.
geo_commit="7f362b4db618e9dc94229d68b685e116ca8da380"
geo_source="1c2632157e3aa3e80c66d0ac74a9bc620a61e18d"
geo="https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat"
fetch "$geo/$geo_commit/geoip.metadb" "$cache/geoip.metadb" \
  6e9acfd264b5549e3fd39063150143b22d52f9209002c08c4cb9634ddd211b4c
fetch "$geo/$geo_commit/geosite.dat" "$cache/GeoSite.dat" \
  bec00d6af03846c07318a7c362887d69d08530c4ea14979049138381d24c8ece
fetch "$geo/$geo_source/LICENSE" "$cache/MetaCubeX-LICENSE" \
  3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986

if [[ -n "${2:-}" ]]; then
  contents="$2/Contents"
  resources="$contents/Resources/Concord"
  mkdir -p "$contents/Helpers" "$resources"
  install -m 755 "$cache/starter-concord-$arch" "$contents/Helpers/concord"
  COPYFILE_DISABLE=1 tar -czf "$resources/concord-source.tar.gz" -C "$staging" concord
  cp "$staging/concord"/{LICENSE,THIRD_PARTY_NOTICES.md,STARTER.md} "$resources/"
  cp "$cache"/{geoip.metadb,GeoSite.dat,MetaCubeX-LICENSE} "$resources/"
  printf 'MetaCubeX/meta-rules-dat\nData https://github.com/MetaCubeX/meta-rules-dat/tree/%s\nSource and attribution https://github.com/MetaCubeX/meta-rules-dat/tree/%s\n' \
    "$geo_commit" "$geo_source" > "$contents/Resources/Concord/GeoData.txt"
fi
echo "Built Starter Concord $version ($arch)"
