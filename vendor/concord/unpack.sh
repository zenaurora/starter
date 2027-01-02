#!/usr/bin/env bash
# Materialize the same editable source used by the bundle build. Refuse to
# overwrite an existing checkout, including one with unrecorded local changes.
set -euo pipefail
export LC_ALL=C
dest=${1:?Usage: bash vendor/concord/unpack.sh NEW_DIRECTORY}
vendor=$(cd "$(dirname "$0")" && pwd)
archive="$vendor/concord-0.1.1+3.tar.gz"
digest=9d957ac76f898ff7598524f46b77ef1a123cc62bc8f32534592405622836ec6b
echo "$digest  $archive" | shasum -a 256 --check --status
mkdir -p "$(dirname "$dest")"
mkdir "$dest"
tar -xzf "$archive" -C "$dest" --strip-components 1
# New modules live as reviewable Rust files under their upstream paths.
cp -R "$vendor/src/." "$dest/"
for change in "$vendor"/*.patch; do
  (cd "$dest" && /usr/bin/patch -p1 -F 0 -fs) < "$change"
done
cp "$vendor"/{Info.plist,build-starter.sh,STARTER.md} "$dest/"
