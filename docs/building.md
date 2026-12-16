# Build GuildRelay from source

Run all commands from the repository root. Choose the executable for standalone use or the [local package](#build-the-local-package) for the Codex plugin. The package script builds its own executable. You can build and run the offline checks without a Discord token.

If you already have a ZIP, follow the [installation guide](installation.md).

## Prerequisites

Install Git and stable Rust with `rustup`. The [toolchain file](../rust-toolchain.toml) requests `rustfmt` and Clippy. Desktop dependencies require Rust 1.92 or newer. Building the bundled SQLCipher and OpenSSL libraries requires a C toolchain, Make and a full Perl installation.

- **Windows** — Install the Visual Studio C++ desktop tools, the Windows SDK with `rc.exe` and native Perl such as [Strawberry Perl](https://strawberryperl.com/). If Git Bash selects its bundled Perl, set `OPENSSL_SRC_PERL` to the full path of the native `perl.exe`.
- **macOS** — Install the Xcode Command Line Tools.
- **Linux** — Install `pkg-config` and the development files for D-Bus, GTK 3 and WebKitGTK 4.1. On Debian or Ubuntu, use `pkg-config`, `libdbus-1-dev`, `libgtk-3-dev` and `libwebkit2gtk-4.1-dev`. The package test uses `readelf` from `binutils` to check dynamic D-Bus linkage.

## Build the executable

Run `cargo build --locked --release` in PowerShell or a Unix shell. Use the commands for your platform to check the version and open the [desktop panel](panel.md).

| Platform | Check the version | Open the panel |
|---|---|---|
| Windows (PowerShell) | `.\target\release\guild-relay.exe --version` | `.\target\release\guild-relay.exe panel` |
| macOS and Linux | `./target/release/guild-relay --version` | `./target/release/guild-relay panel` |

The version output should match `package.version` in [Cargo.toml](../Cargo.toml). To inspect commands and options, replace `--version` with `--help`.

For a build without the desktop window, run `cargo build --locked --release --no-default-features`. The CLI and embedded MCP resource remain available. Both builds use the same output path.

The panel embeds the [shared SVG](../assets/guild-relay.svg). Windows embeds the [multi-size ICO](../assets/guild-relay.ico) in the executable. Linux uses the [PNG](../assets/guild-relay.png) for GTK windows. Building from source requires no image conversion tools.

## Build the local package

Build on the target operating system and CPU architecture. Use Python 3.11 or newer. The packager and package tests use the Python standard library. Substitute `python3` for `python` if needed.

1. Run `python -B scripts/package.py`. The [packaging script](../scripts/package.py) builds the desktop executable, generates the schemas and bundles the [setup skill](../plugins/codex/skills/setup/SKILL.md), [Discord skill](../plugins/codex/skills/discord/SKILL.md), MCP configuration and [MIT license](../LICENSE). It generates light and dark variants of the shared SVG for the Codex plugin listing and composer.
2. Run `python -B tests/package.py`. The [package test](../tests/package.py) verifies the checksum, compares the archive with the generated files and checks the plugin listing, MCP server, desktop configuration, panel fallback and discovery permissions offline.

The package contains the standard `mcp.json` and a generated `.codex-plugin/plugin.json` for Codex desktop. The [environment list](../scripts/artifacts.py) forwards desktop connection and runtime paths by name. It excludes thread IDs and credentials. Both manifests launch the same executable. The embedded panel reports the Cargo package version during `ui/initialize`.

Edit the [plugin manifest](../plugins/codex/plugin.json) to change the descriptions, capability labels, theme colors or suggested prompts. The packager uses `extensions.com.openai.interface.category` for the local marketplace entry. Keep `extensions.com.openai.onboardingSkill` alongside `interface` and point it to the packaged setup file. The [archive checks](../scripts/artifacts.py) require both skills and the setup display metadata.

| Output | Purpose |
|---|---|
| `target/marketplace/` | Local marketplace and desktop launcher. |
| `target/dist/GuildRelay-<version>-<os>-<arch>.zip` | Native package. The archive name, plugin manifest, CLI and MCP server use `package.version` from `Cargo.toml`. |
| Matching `.zip.sha256` file | SHA-256 digest and archive filename. |

Rebuilding replaces the generated files for that platform. Use `target/marketplace/` as the [Codex marketplace root](installation.md#install-the-codex-plugin) or [install the archive](installation.md#install-guildrelay) in a separate directory.

### Third-party notices

The [notice generator](../scripts/notices.py) reads the crates Cargo compiled, including build dependencies. It groups matching license texts in `plugins/guild-relay/THIRD-PARTY-NOTICES.txt` and lists the corresponding source archives. Keep that file and `LICENSE` with the executable.

When changing dependencies, review their redistribution terms and bundled native code. Check the [supplemental texts](../scripts/licenses) for crates that omit license files. Verify the upstream revision and SDK contents before replacing a pinned notice or loader checksum. A missing license or an unknown WebView2 loader stops packaging.

## Development conventions

- Write project content in English. Save text as UTF-8 without a BOM and use LF line endings. Keep `Cargo.lock` in version control.
- Keep business rules in the core. Add focused tests with each feature using synthetic data.
- Keep credentials, private channel content, user settings and runtime databases out of the repository.

[Git attributes](../.gitattributes) specify LF for text files. To reject CRLF text at staging time in a fresh clone, configure that clone locally.

```sh
git config --local core.autocrlf false
git config --local core.eol lf
git config --local core.safecrlf true
```

## Check changes

Run `bash scripts/check.sh` in Bash or Git Bash. From PowerShell on Windows, use Git for Windows' Bash executable.

```powershell
& "$env:ProgramFiles\Git\bin\bash.exe" scripts/check.sh
```

The [check script](../scripts/check.sh) checks for carriage returns and UTF-8 byte order marks, then runs `rustfmt`, Clippy with warnings denied and the Rust tests. Run `cargo fmt --all` to format Rust code. Run the [panel checks](panel.md#offline-checks) separately for UI changes.

Run `python -B tests/release.py` for offline checks of tag matching, target detection, archive integrity and signing failure handling. The tests use synthetic executable headers and signing fixtures. The [CI workflow](../.github/workflows/ci.yml) calls the [native build workflow](../.github/workflows/build.yml) for Windows, macOS and Linux. See the [release guide](releasing.md) for publication and signing.

Run `python -B tests/test_process_tree.py` to check that a timeout stops the launcher and its child processes even when a child holds an output pipe open. This check runs in CI without Codex.

With a Codex CLI that supports `plugin/read` and `mcpServerStatus/list`, run `python -B tests/codex_install.py` after building the package. The test installs a synthetic older version in a temporary profile, upgrades it from the same path and compares the cached files. It checks the installed version, listing, onboarding skill, tools and both panel entrypoints before removing the test plugin. [Check sidebar visibility](installation.md#verify-the-installation) in the desktop app separately.
