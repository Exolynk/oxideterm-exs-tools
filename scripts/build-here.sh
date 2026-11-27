#!/usr/bin/env bash
# Builds and packages ExS Tools for the machine this runs on (macOS or Linux).
#
#   scripts/build-here.sh   -> dist/com.exolynk.exs-tools-<version>-<target>.zip
#
# Requires Rust (https://rustup.rs) and python3.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64)  target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  Linux-aarch64) target=aarch64-unknown-linux-gnu ;;
  Linux-x86_64)  target=x86_64-unknown-linux-gnu ;;
  *) echo "Unsupported platform: $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac
cd "$ROOT"
cargo build --release --locked
"$ROOT/scripts/package.sh" "$target" "$ROOT/target/release/exs-tools"
