#!/usr/bin/env bash
# Builds the Rust core as a universal static library for the Swift app.
# Usage: scripts/build-core.sh [debug|release]   (default: release)
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
repo=$(cd -- "$here/.." && pwd)
profile=${1:-release}
export PATH="$HOME/.cargo/bin:$PATH"
export MACOSX_DEPLOYMENT_TARGET=15.0
flags=(-p omarchy-mail-ffi --locked)
[[ "$profile" == release ]] && flags+=(--release)
out="$here/.build-rust"
mkdir -p "$out"
libs=()
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  if [[ "${ONLY_NATIVE:-}" == 1 && "$target" != "$(uname -m | sed 's/arm64/aarch64/')-apple-darwin" ]]; then
    continue
  fi
  (cd "$repo" && cargo build "${flags[@]}" --target "$target")
  libs+=("$repo/target/$target/$profile/libomarchy_mail_ffi.a")
done
lipo -create "${libs[@]}" -output "$out/libomarchy_mail_ffi.a"
lipo -info "$out/libomarchy_mail_ffi.a"
