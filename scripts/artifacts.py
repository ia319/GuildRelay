"""Shared release identity and integrity checks for native GuildRelay archives."""

import hashlib
import json
from pathlib import Path
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SPEC = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]
VERSION = SPEC["version"]
LAUNCHERS = {"windows": "GuildRelay.cmd", "macos": "GuildRelay.command", "linux": "GuildRelay.sh"}
ARCHES = ("x86_64", "aarch64")
PLUGIN = Path("plugins/guild-relay")
DESKTOP_ENV = [
    "CODEX_APP_TOOLS_PIPE_PATH", "CODEX_APP_TOOLS_CALLER_HOST_ID",
    "CODEX_MCP_NODE_PATH", "CODEX_BROWSER_USE_NODE_PATH", "CODEX_ELECTRON_RESOURCES_PATH",
    "CODEX_HOME", "USERPROFILE", "LOCALAPPDATA", "HOME",
]
ONBOARDING_SKILL = "skills/setup/SKILL.md"
SKILL_FILES = ("skills/discord/SKILL.md", ONBOARDING_SKILL, "skills/setup/agents/openai.yaml")


def desktop_overlay(server):
    """Pass desktop paths through the Codex overlay without embedding their values."""
    return {
        "name": "guild-relay", "version": VERSION,
        "mcpServers": {"guild-relay": {**server, "env_vars": DESKTOP_ENV}},
    }


def binary_target(data):
    """Read the machine type from the executable, independent of the packaging interpreter."""
    if data.startswith(b"MZ"):
        offset = int.from_bytes(data[60:64], "little")
        if data[offset:offset + 4] != b"PE\x00\x00":
            raise ValueError("Invalid PE signature")
        system, machine, codes = "windows", data[offset + 4:offset + 6], (0x8664, 0xAA64)
    elif data.startswith(b"\x7fELF\x02\x01"):
        system, machine, codes = "linux", data[18:20], (62, 183)
    elif data.startswith(b"\xcf\xfa\xed\xfe"):
        system, machine, codes = "macos", data[4:8], (0x01000007, 0x0100000C)
    else:
        raise ValueError("Expected a native 64-bit PE, ELF or Mach-O executable")
    return system, ARCHES[codes.index(int.from_bytes(machine, "little"))]


def archive_name(system, arch):
    if system not in LAUNCHERS or arch not in ARCHES:
        raise ValueError("Unsupported release target")
    return f"GuildRelay-{VERSION}-{system}-{arch}.zip"


def checksum(path):
    with path.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    return f"{digest}  {path.name}\n"


def verify_archive(path, system, arch):
    """Check downloaded bytes and target identity before signing or publishing."""
    if (path.name != archive_name(system, arch)
            or path.with_suffix(".zip.sha256").read_bytes() != checksum(path).encode("utf-8")):
        raise ValueError(f"Unexpected filename or checksum: {path.name}")
    binary = "guild-relay.exe" if system == "windows" else "guild-relay"
    executable = f"{PLUGIN.as_posix()}/bin/{binary}"
    with zipfile.ZipFile(path) as package:
        expected = {".agents/plugins/marketplace.json", LAUNCHERS[system], executable}
        expected.update(f"{PLUGIN.as_posix()}/{name}" for name in (
            "plugin.json", ".codex-plugin/plugin.json", "mcp.json", "LICENSE", "THIRD-PARTY-NOTICES.txt",
            "assets/logo.svg", "assets/logo-dark.svg",
            "schemas/observation.json", "schemas/subscription.json", *SKILL_FILES,
        ))
        if sorted(package.namelist()) != sorted(expected):
            raise ValueError("Unexpected archive contents")
        manifest = json.loads(package.read("plugins/guild-relay/plugin.json").decode("utf-8"))
        if manifest["version"] != VERSION or manifest["name"] != "guild-relay":
            raise ValueError("Unexpected plugin identity")
        server = {"type": "stdio", "command": f"./bin/{binary}", "args": ["mcp"]}
        mcp = json.loads(package.read("plugins/guild-relay/mcp.json").decode("utf-8"))
        overlay = json.loads(package.read("plugins/guild-relay/.codex-plugin/plugin.json").decode("utf-8"))
        if mcp.get("mcpServers") != {"guild-relay": server} or overlay != desktop_overlay(server):
            raise ValueError("Invalid desktop server configuration")
        extension = manifest.get("extensions", {}).get("com.openai", {})
        if extension.get("onboardingSkill") != "./" + ONBOARDING_SKILL:
            raise ValueError("Invalid onboarding skill path")
        if binary_target(package.read(executable)) != (system, arch):
            raise ValueError("Mislabeled executable")
    return executable
