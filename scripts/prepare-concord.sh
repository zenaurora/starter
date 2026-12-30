#!/usr/bin/env bash
# Run by bundle-macos.sh. Plain cargo builds stay offline and never install a core.
set -euo pipefail
cd "$(dirname "$0")/.."

tag='v0.1.1%2B3'
version='v0.1.1.3'
cache="target/concord/$version"
case "${1:-$(uname -m)}" in
  arm64|aarch64) arch=aarch64; digest=63ce5f73edd5478e2ff8ca7e78c97e0e240a9b616a718733059dbdf00830b794 ;;
  x86_64) arch=x86_64; digest=c5d2b139020c708194d396a6fe09dbe576999c4ad122b89bb4a5cdf856fd9fb8 ;;
  *) echo "Unsupported Concord architecture: $1" >&2; exit 1 ;;
esac

mkdir -p "$cache"
staging=$(mktemp -d "$cache/.prepare.XXXXXX")
trap 'rm -rf "$staging"' EXIT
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

# Fail closed on a changed release. Keep the original archive with the executable
# so every copy of Starter includes the matching source, license and build files.
fetch "https://github.com/concord-net/concord/releases/download/$tag/concord-$version-$arch-apple-darwin" \
  "$cache/concord-$arch" "$digest"
fetch "https://codeload.github.com/concord-net/concord/tar.gz/refs/tags/$tag" \
  "$cache/concord-source.tar.gz" 9d957ac76f898ff7598524f46b77ef1a123cc62bc8f32534592405622836ec6b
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
chmod 755 "$cache/concord-$arch"
tar -xzf "$cache/concord-source.tar.gz" -C "$staging" --strip-components 1 \
  concord-0.1.1-3/LICENSE concord-0.1.1-3/THIRD_PARTY_NOTICES.md
cp "$staging/LICENSE" "$staging/THIRD_PARTY_NOTICES.md" "$cache/"

if [[ -n "${2:-}" ]]; then
  contents="$2/Contents"
  mkdir -p "$contents/Helpers" "$contents/Resources/Concord"
  install -m 755 "$cache/concord-$arch" "$contents/Helpers/concord"
  cp "$cache"/{LICENSE,THIRD_PARTY_NOTICES.md,concord-source.tar.gz,geoip.metadb,GeoSite.dat,MetaCubeX-LICENSE} "$contents/Resources/Concord/"
  printf 'MetaCubeX/meta-rules-dat\nData https://github.com/MetaCubeX/meta-rules-dat/tree/%s\nSource and attribution https://github.com/MetaCubeX/meta-rules-dat/tree/%s\n' \
    "$geo_commit" "$geo_source" > "$contents/Resources/Concord/GeoData.txt"
fi
echo "Prepared Concord $version ($arch)"
