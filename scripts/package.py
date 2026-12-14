"""Build the native GuildRelay marketplace and a versioned release archive."""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tomllib
import zipfile

from notices import notices

ROOT = Path(__file__).resolve().parents[1]
SPEC = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
VERSION = SPEC["version"]
MARKET = ROOT / "target/marketplace"
DIST = ROOT / "target/dist"
PLUGIN = Path("plugins/guild-relay")
LAUNCHER = {"win32": "GuildRelay.cmd", "darwin": "GuildRelay.command", "linux": "GuildRelay.sh"}[sys.platform]
BINARY = "guild-relay.exe" if sys.platform == "win32" else "guild-relay"


def build():
    # Use Cargo's reported binary even with a custom target directory.
    output = subprocess.check_output(
        ["cargo", "build", "--locked", "--release", "--message-format=json-render-diagnostics"],
        cwd=ROOT, encoding="utf-8",
    )
    binary = None
    manifests = set()
    for line in output.splitlines():
        event = json.loads(line)
        if event["reason"] != "compiler-artifact":
            continue
        manifest = Path(event["manifest_path"])
        if manifest != ROOT / "Cargo.toml":
            if not event["package_id"].startswith("registry+https://github.com/rust-lang/crates.io-index#"):
                raise ValueError(f"Review the source of {event['package_id']}")
            if event["target"]["name"] == "libdbus_sys" and "vendored" in event["features"]:
                raise ValueError("Linux packages require system D-Bus")
            manifests.add(manifest)
        elif event.get("executable"):
            binary = Path(event["executable"])
    if binary is None:
        raise RuntimeError("Cargo did not report a GuildRelay executable")
    if subprocess.check_output([binary, "--version"], encoding="utf-8").strip() != f"GuildRelay {VERSION}":
        raise ValueError("The executable version differs from Cargo.toml")
    return binary, manifests


def marketplace_files(binary, manifests):
    template = ROOT / "plugins/codex"
    manifest = json.loads((template / "plugin.json").read_text(encoding="utf-8"))
    manifest.update(version=VERSION, license=SPEC["license"])
    mcp = json.loads((template / "mcp.json").read_text(encoding="utf-8"))
    mcp["mcpServers"]["guild-relay"]["command"] = "${PLUGIN_ROOT}/bin/" + BINARY
    index = {
        "name": "guild-relay-local",
        "plugins": [{
            "name": manifest["name"],
            "source": {"source": "local", "path": "./" + PLUGIN.as_posix()},
            "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
            "category": "Productivity",
        }],
    }
    if sys.platform == "win32":
        launcher = '@start "" /b "%~dp0plugins\\guild-relay\\bin\\guild-relay.exe" panel\n'
    else:
        launcher = '#!/bin/sh\nexec "$(dirname "$0")/plugins/guild-relay/bin/guild-relay" panel\n'
    files = {
        Path(".agents/plugins/marketplace.json"): index,
        Path(LAUNCHER): launcher,
        PLUGIN / "plugin.json": manifest,
        PLUGIN / "mcp.json": mcp,
        PLUGIN / "LICENSE": (ROOT / "LICENSE").read_text(encoding="utf-8"),
        PLUGIN / "THIRD-PARTY-NOTICES.txt": notices(manifests),
        PLUGIN / "skills/discord/SKILL.md": (template / "skills/discord/SKILL.md").read_text(encoding="utf-8"),
        PLUGIN / "bin" / BINARY: binary.read_bytes(),
    }
    for kind in ("observation", "subscription"):
        schema = json.loads(subprocess.check_output([binary, "schema", kind], encoding="utf-8"))
        if schema.get("type") != "object":
            raise ValueError(f"Invalid {kind} schema")
        files[PLUGIN / "schemas" / f"{kind}.json"] = schema
    return files


def assemble(files):
    # Keep the staging list explicit. A reused marketplace may contain local files.
    for name, value in files.items():
        path = MARKET / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(value, bytes):
            path.write_bytes(value)
        else:
            if isinstance(value, dict):
                value = json.dumps(value, indent=2, ensure_ascii=False) + "\n"
            path.write_text(value, encoding="utf-8", newline="\n")
        if sys.platform != "win32" and name in (Path(LAUNCHER), PLUGIN / "bin" / BINARY):
            path.chmod(0o755)


def archive(files):
    host = subprocess.check_output(["rustc", "-vV"], encoding="utf-8", cwd=ROOT)
    triple = next(line[6:] for line in host.splitlines() if line.startswith("host: "))
    arch = triple.split("-")[0]
    platform = {"win32": "windows", "linux": "linux", "darwin": "macos"}[sys.platform]
    if arch not in ("x86_64", "aarch64"):
        raise ValueError(f"Unsupported Rust host: {triple}")
    DIST.mkdir(parents=True, exist_ok=True)
    path = DIST / f"GuildRelay-{VERSION}-{platform}-{arch}.zip"
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as package:
        for name in sorted(files):
            package.write(MARKET / name, name.as_posix())
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    path.with_suffix(".zip.sha256").write_text(f"{digest}  {path.name}\n", encoding="utf-8", newline="\n")
    return path


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="Check the release tag against Cargo.toml before building")
    args = parser.parse_args()
    if args.tag is not None and args.tag != f"v{VERSION}":
        parser.error(f"Expected release tag v{VERSION}")
    files = marketplace_files(*build())
    assemble(files)
    print(MARKET)
    print(archive(files))
