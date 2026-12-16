"""Build the native GuildRelay marketplace and a versioned release archive."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import xml.etree.ElementTree as ET
import zipfile

from artifacts import (
    LAUNCHERS, PLUGIN, ROOT, SKILL_FILES, SPEC, VERSION, archive_name, binary_target, checksum,
    desktop_overlay, verify_archive,
)
from notices import notices

MARKET = ROOT / "target/marketplace"
DIST = ROOT / "target/dist"
SYSTEM = {"win32": "windows", "darwin": "macos", "linux": "linux"}[sys.platform]
LAUNCHER = LAUNCHERS[SYSTEM]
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


def plugin_icons():
    # Codex selects the theme asset itself. Freeze the fill so a system
    # color preference cannot override the host's choice.
    namespace = "http://www.w3.org/2000/svg"
    ET.register_namespace("", namespace)
    icon = ET.fromstring((ROOT / "assets/guild-relay.svg").read_text(encoding="utf-8"))
    for style in icon.findall(f"{{{namespace}}}style"):
        icon.remove(style)
    for filename, fill in (("logo.svg", "#141414"), ("logo-dark.svg", "#ffffff")):
        icon.set("fill", fill)
        yield PLUGIN / "assets" / filename, ET.tostring(icon, encoding="unicode") + "\n"


def marketplace_files(binary, manifests):
    template = ROOT / "plugins/codex"
    manifest = json.loads((template / "plugin.json").read_text(encoding="utf-8"))
    manifest.update(version=VERSION, license=SPEC["license"])
    mcp = json.loads((template / "mcp.json").read_text(encoding="utf-8"))
    mcp["mcpServers"]["guild-relay"]["command"] = "./bin/" + BINARY
    index = {
        "name": "guild-relay-local",
        "plugins": [{
            "name": manifest["name"],
            "source": {"source": "local", "path": "./" + PLUGIN.as_posix()},
            "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
            "category": manifest["extensions"]["com.openai"]["interface"]["category"],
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
        PLUGIN / ".codex-plugin/plugin.json": desktop_overlay(mcp["mcpServers"]["guild-relay"]),
        PLUGIN / "mcp.json": mcp,
        PLUGIN / "LICENSE": (ROOT / "LICENSE").read_text(encoding="utf-8"),
        PLUGIN / "THIRD-PARTY-NOTICES.txt": notices(manifests),
        PLUGIN / "bin" / BINARY: binary.read_bytes(),
    }
    for name in SKILL_FILES:
        files[PLUGIN / name] = (template / name).read_text(encoding="utf-8")
    files.update(plugin_icons())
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
    system, arch = binary_target(files[PLUGIN / "bin" / BINARY])
    if system != SYSTEM:
        raise ValueError("Build the package on its target operating system")
    DIST.mkdir(parents=True, exist_ok=True)
    path = DIST / archive_name(system, arch)
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as package:
        for name in sorted(files):
            package.write(MARKET / name, name.as_posix())
    path.with_suffix(".zip.sha256").write_text(checksum(path), encoding="utf-8", newline="\n")
    verify_archive(path, system, arch)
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
