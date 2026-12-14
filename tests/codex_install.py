"""Verify local Codex install, upgrade and removal against an isolated test profile."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MARKET = ROOT / "target/marketplace"
NAME = "guild-relay-local"
PLUGIN = f"guild-relay@{NAME}"
FOLDER = Path("plugins/guild-relay")
BINARY = Path("bin") / ("guild-relay.exe" if sys.platform == "win32" else "guild-relay")
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]


def verify(base):
    home = base / "codex"
    home.mkdir()
    # Start with an empty CLI home and no inherited account, tokens or thread ID.
    system = {"SYSTEMROOT", "SYSTEMDRIVE", "COMSPEC", "WINDIR", "PATH", "PATHEXT", "TMP", "TEMP", "TMPDIR", "LANG"}
    env = {k: v for k, v in os.environ.items() if k.upper() in system}
    env.update(CODEX_HOME=str(home), HOME=str(base), USERPROFILE=str(base), APPDATA=str(base / "roaming"),
               LOCALAPPDATA=str(base / "local"), GUILD_RELAY_HEADLESS="1")
    codex = shutil.which("codex")
    if not codex:
        raise SystemExit("Install the Codex CLI to run the plugin lifecycle test.")

    def cli(*args):
        result = subprocess.run([codex, "plugin", *args, "--json"], cwd=base, env=env,
                                capture_output=True, encoding="utf-8", timeout=30)
        if result.returncode:
            raise RuntimeError(result.stderr)
        return json.loads(result.stdout)

    # The baseline is a synthetic local package, never a published version.
    source = base / "local marketplace"
    shutil.copytree(MARKET, source)
    previous = source / FOLDER
    manifest = previous / "plugin.json"
    metadata = json.loads(manifest.read_text(encoding="utf-8"))
    metadata["version"] = "0.0.0-test.1"
    manifest.write_text(json.dumps(metadata), encoding="utf-8", newline="\n")
    (previous / BINARY).write_bytes(b"old executable fixture")
    (previous / "skills/discord/SKILL.md").write_text("# Old skill\n", encoding="utf-8", newline="\n")
    cli("marketplace", "add", str(source))
    old = cli("add", PLUGIN)
    assert old["version"] == metadata["version"]
    assert Path(old["installedPath"]).resolve().is_relative_to(home)
    assert (Path(old["installedPath"]) / BINARY).read_bytes() == b"old executable fixture"

    shutil.copytree(MARKET, source, dirs_exist_ok=True)
    updated = cli("add", PLUGIN)
    cached = Path(updated["installedPath"]).resolve()
    assert cached.is_relative_to(home) and updated["version"] == VERSION
    installed = cli("list", "--marketplace", NAME)["installed"]
    assert len(installed) == 1 and installed[0]["enabled"] and installed[0]["version"] == VERSION
    for path in (MARKET / FOLDER).rglob("*"):
        if path.is_file():
            assert (cached / path.relative_to(MARKET / FOLDER)).read_bytes() == path.read_bytes()
    version = subprocess.check_output([cached / BINARY, "--version"], env=env, cwd=base, encoding="utf-8")
    assert version.strip() == f"GuildRelay {VERSION}"

    cli("remove", PLUGIN)
    assert not cli("list", "--marketplace", NAME)["installed"]
    cli("marketplace", "remove", NAME)
    print(f"Verified Codex installation, upgrade to {VERSION}, cached files and removal.")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="guildrelay-codex-") as directory:
        verify(Path(directory).resolve())
