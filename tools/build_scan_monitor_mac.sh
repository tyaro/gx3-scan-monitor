#!/bin/sh
set -eu

if [ "$(uname -s)" != Darwin ]; then
  echo "SCAN-monitorのmacOSアプリはmacOSでビルドしてください。" >&2
  exit 1
fi

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
target=$(rustc -vV | awk '/^host: / { print $2 }')
rust_build="$root/rust/target"
ui="$root/apps/scan-monitor"
sidecars="$ui/src-tauri/binaries"

cargo build --locked --manifest-path "$root/rust/Cargo.toml" --target-dir "$rust_build" --release -p gx3sim
mkdir -p "$sidecars"
install -m 755 "$rust_build/release/gx3sim" "$sidecars/gx3sim-$target"

cd "$ui"
pnpm build
npx --yes @tauri-apps/cli@2.13.0 build --bundles app -- --locked
