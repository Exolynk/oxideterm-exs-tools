# ExS Tools for OxideTerm

Check, run and test **ExS (Exolynk Xtension Script)** files from the
[OxideTerm](https://github.com/AnalyseDeCircuit/oxideterm) IDE with the
[exs command-line tool](https://github.com/Exolynk/exs) (`exs check`, `exs run`, `exs test`).

ExS Tools complements the [ExS Language Support](https://github.com/Exolynk/oxideterm-exs)
plugin, which provides syntax highlighting and file icons. OxideTerm keeps language plugins
and plugins that run programs separate, so the two are installed independently.

## What it does

The **ExS Tools** tab (activity bar, or command palette → *ExS: Open ExS Tools*) acts on the
active `.exs` file of an IDE project opened over SSH:

| Action | Command | Command palette |
| --- | --- | --- |
| Check | `exs check <file>` | *ExS: Check current file* |
| Run | `exs run <file>` | *ExS: Run current file* |
| Test file | `exs test <file>` | *ExS: Test current file* |
| Test project | `exs test <project root>` | *ExS: Test project* |

Unsaved changes are saved first (setting *Save the file before running*).

## Where exs runs

Choose in **Plugin Manager → ExS Tools → Settings → Run ExS on**:

### Remote server (default)

The command is typed into the terminal of the IDE connection, so exs runs on the server
where the files are, and imported `.exs` files resolve normally. The output appears in that
terminal.

1. Install exs on the server: `cargo install exs-cli`
2. Open a terminal for the same connection as the IDE project.
3. If `exs` isn't on the server's `PATH`, set *exs command on the server*, e.g. `~/.cargo/bin/exs`.

### This computer

ExS Tools downloads the active file through SFTP, runs the exs installed on this computer on a
temporary copy, and shows the output in the tab. Imports of other `.exs` files aren't available
in this mode, and *Test project* needs the remote server mode.

1. Install exs locally: `cargo install exs-cli`
2. Set *Run ExS on* to *This computer*.
3. Without a path, *exs command on this computer* is searched in `PATH`, `~/.cargo/bin`,
   `/opt/homebrew/bin` and `/usr/local/bin`. Otherwise enter the absolute path.

Platform-specific ExS host functions (such as `exo::…`) aren't available in the exs CLI; use the
Exolynk platform for scripts that depend on them.

## Permissions

| Capability | Used for |
| --- | --- |
| `ui.write` | The ExS Tools tab, command palette entries and toasts |
| `ide.read` | Path of the active file and the IDE project |
| `ide.write` | Saving the active file before a run |
| `terminal.write` | Typing the exs command into the connection's terminal (server mode) |
| `filesystem.read` | Downloading the active file through SFTP (local mode) |

As a process plugin, ExS Tools runs as a native program with your user's permissions
(`runtime.process.trusted`). It only starts the configured exs binary.

## Build

```sh
cargo test
cargo build --release
scripts/package.sh x86_64-unknown-linux-gnu target/release/exs-tools
```

On macOS or Linux, `scripts/build-here.sh` builds and packages for the current machine in one
step. From Linux, a macOS (Apple Silicon) build can be cross-compiled with
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild) and Zig 0.13.0 on `PATH`:
`rustup target add aarch64-apple-darwin && cargo zigbuild --release --target aarch64-apple-darwin`.
Zig adds the ad-hoc code signature that Apple Silicon requires.
`scripts/package.sh <target> <binary>` writes `dist/com.exolynk.exs-tools-<version>-<target>.zip`
and prints its size and SHA-256. Windows packages use `bin/exs-tools.exe` as entry.

The integration tests in `tests/protocol.rs` drive the real binary through a simulated
OxideTerm host. Set `EXS_TOOLS_TEST_EXS` to a local exs binary to include the local-mode test.

## Release

Releases are currently built locally and uploaded by hand:

1. Set the same version in `plugin/plugin.json` and `Cargo.toml`.
2. Build and package each target (see *Build*), e.g. static Linux builds with
   `--target x86_64-unknown-linux-musl` / `aarch64-unknown-linux-musl` and the macOS build
   with cargo-zigbuild.
3. `gh release create v<version> dist/*.zip --title v<version> --notes-file notes.md`, with
   each package's size and SHA-256 (printed by `scripts/package.sh`) in the notes.

`ci/release.yml` is an inactive GitHub Actions workflow that automates these steps for all
platforms (Linux, macOS Apple Silicon and Intel, Windows). Move it to
`.github/workflows/release.yml` to enable it; it then runs on every pushed `v*` tag.

## License

MIT, Copyright (c) 2026 Exolynk. See `LICENSE`.
