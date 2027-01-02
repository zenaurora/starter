#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
if ! command -v cmake >/dev/null; then
  echo "Building Concord requires CMake. Install it with brew install cmake." >&2
  exit 1
fi
export CONCORD_MACOS_INFO_PLIST="$PWD/Info.plist"
cargo build --locked --release -p concord-desktop --no-default-features
