#!/usr/bin/env bash
# Packages one platform build of ExS Tools as an OxideTerm plugin ZIP.
#
#   scripts/package.sh <oxideterm-target> <path-to-exs-tools-binary>
#
# <oxideterm-target> is one of the marketplace targets, e.g. aarch64-apple-darwin,
# x86_64-unknown-linux-gnu or x86_64-pc-windows-msvc. The ZIP is written to
# dist/com.exolynk.exs-tools-<version>-<target>.zip with plugin.json at its root,
# and its size and SHA-256 are printed for the marketplace submission.
set -euo pipefail

TARGET="${1:?usage: scripts/package.sh <target> <binary>}"
BINARY="${2:?usage: scripts/package.sh <target> <binary>}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

python3 - "$ROOT" "$TARGET" "$BINARY" <<'PY'
import hashlib, json, os, sys, zipfile

root, target, binary = sys.argv[1:4]
manifest = json.load(open(os.path.join(root, "plugin", "plugin.json")))
cargo_version = next(
    line.split('"')[1] for line in open(os.path.join(root, "Cargo.toml"))
    if line.startswith("version")
)
if manifest["version"] != cargo_version:
    sys.exit(f"plugin.json version {manifest['version']} != Cargo.toml version {cargo_version}")

windows = "windows" in target
entry = "bin/exs-tools.exe" if windows else "bin/exs-tools"
manifest["runtime"]["entry"] = entry

files = {
    "plugin.json": (json.dumps(manifest, indent=2) + "\n").encode(),
    entry: open(binary, "rb").read(),
    "LICENSE": open(os.path.join(root, "LICENSE"), "rb").read(),
    "README.md": open(os.path.join(root, "README.md"), "rb").read(),
}
os.makedirs(os.path.join(root, "dist"), exist_ok=True)
archive = os.path.join(root, "dist", f"{manifest['id']}-{manifest['version']}-{target}.zip")
with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
    for name, data in files.items():
        info = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        # The process entry must be executable on macOS and Linux.
        info.external_attr = (0o755 if name == entry else 0o644) << 16
        z.writestr(info, data)
data = open(archive, "rb").read()
print(f"{target} | {os.path.basename(archive)} | {len(data)} bytes | sha256:{hashlib.sha256(data).hexdigest()}")
PY
