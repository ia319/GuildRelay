"""Verify local Codex install, upgrade and removal against an isolated test profile."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib

from process_tree import process_tree

ROOT = Path(__file__).resolve().parents[1]
MARKET = ROOT / "target/marketplace"
NAME = "guild-relay-local"
PLUGIN = f"guild-relay@{NAME}"
FOLDER = Path("plugins/guild-relay")
BINARY = Path("bin") / ("guild-relay.exe" if sys.platform == "win32" else "guild-relay")
VERSION = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]


def check_installed_plugin(codex, base, env, source):
    """Check onboarding and tool discovery through the installed host."""
    with process_tree([codex, "app-server"], cwd=base, env=env, timeout=30, stderr=subprocess.DEVNULL) as server:
        def request(identifier, method, params):
            packet = {"id": identifier, "method": method, "params": params}
            print(json.dumps(packet), file=server.stdin, flush=True)
            for line in server.stdout:
                reply = json.loads(line)
                if reply.get("id") == identifier:
                    assert "result" in reply, reply
                    return reply["result"]
            raise RuntimeError(f"Codex closed the connection during {method}")

        request(1, "initialize", {"clientInfo": {"name": "guildrelay-test", "version": VERSION},
                                  "capabilities": {"experimentalApi": True}})
        print('{"method":"initialized","params":{}}', file=server.stdin, flush=True)
        detail = request(2, "plugin/read", {
            "marketplacePath": str(source / ".agents/plugins/marketplace.json"),
            "pluginName": "guild-relay",
        })["plugin"]
        servers = request(3, "mcpServerStatus/list", {"detail": "toolsAndAuthOnly"})["data"]
        # A tool call must use the loaded thread, even when the client forwards
        # stale metadata from a different tab. No model or bot is needed.
        threads = []
        for number in (4, 6):
            thread = request(number, "thread/start", {
                "cwd": str(base), "ephemeral": True, "sandbox": "read-only",
            })["thread"]["id"]
            threads.append(thread)
            preview = request(number + 1, "mcpServer/tool/call", {
                "threadId": thread, "server": "guild-relay", "tool": "guild_relay",
                "meta": {"threadId": threads[0]},
                "arguments": {"op": "preview", "link": "https://discord.com/channels/1/2"},
            })["structuredContent"]
            assert preview["status"] == "preview" and preview["spec"]["conversation"] == thread
        assert threads[0] != threads[1]
        again = request(8, "mcpServer/tool/call", {
            "threadId": threads[0], "server": "guild-relay", "tool": "guild_relay",
            "arguments": {"op": "preview", "link": "https://discord.com/channels/1/2"},
        })["structuredContent"]
        assert again["spec"]["conversation"] == threads[0]
        # A global launch permits only the app tool on this host thread.
        def sidebar(identifier, thread, arguments):
            return request(identifier, "mcpServer/tool/call", {
                "threadId": thread, "server": "guild-relay", "tool": "guild_relay_manager",
                "arguments": arguments,
            })["structuredContent"]

        assert sidebar(9, threads[0], {})["view"] == "embedded"
        args = {"view_id": "a" * 32, "op": "preview", "link": "https://discord.com/channels/1/2",
                "destination": threads[1]}
        assert sidebar(10, threads[0], args)["spec"]["conversation"] == threads[1]
        assert sidebar(11, threads[1], args)["reason"] == "sidebar_not_open"
        assert sidebar(12, threads[0], {"view_id": "a" * 32, "op": "manage",
                                        "action": "authorize"})["status"] == "error"
        relay = next(server for server in servers if server["name"] == "guild-relay")
        for number, (tool, page) in enumerate([("guild_relay_panel", "panel"),
                                               ("guild_relay_manager", "manager")], start=13):
            uri = relay["tools"][tool]["_meta"]["ui"]["resourceUri"]
            assert uri == f"ui://guild-relay/{VERSION}/{page}.html"
            resource = request(number, "mcpServer/resource/read", {
                "threadId": threads[0], "server": "guild-relay", "uri": uri,
            })["contents"][0]
            assert resource["uri"] == uri and f'version: "{VERSION}"' in resource["text"]
    assert detail["mcpServers"] == ["guild-relay"], detail["mcpServers"]
    assert {"guild_relay", "guild_relay_panel"} <= relay["tools"].keys()
    panel = relay["tools"]["guild_relay_panel"]
    assert panel["title"] == "GuildRelay"
    assert panel["_meta"]["openai/ui"]["entrypoints"] == [{"type": "thread"}]
    manager = relay["tools"]["guild_relay_manager"]
    assert manager["_meta"]["openai/ui"]["entrypoints"] == [{"type": "global"}]
    assert manager["_meta"]["ui"]["visibility"] == ["app"]
    setup = detail["onboardingSkill"]
    assert setup and setup["enabled"] and setup["name"] == "guild-relay:setup"
    assert setup["interface"]["displayName"] == "Set up GuildRelay"
    assert {s["name"] for s in detail["skills"] if s["enabled"]} == {"guild-relay:discord", "guild-relay:setup"}
    packaged = json.loads((MARKET / FOLDER / "plugin.json").read_text(encoding="utf-8"))
    interface = packaged["extensions"]["com.openai"]["interface"]
    for field in ("displayName", "developerName", "shortDescription", "longDescription",
                  "category", "capabilities", "defaultPrompt", "brandColor"):
        assert detail["summary"]["interface"][field] == interface[field], field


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
        with process_tree([codex, "plugin", *args, "--json"], cwd=base, env=env, timeout=30) as child:
            output, errors = child.communicate()
        if child.returncode:
            raise RuntimeError(errors)
        return json.loads(output)

    # Model an upgrade from a local package that had only the Discord skill.
    source = base / "local marketplace"
    shutil.copytree(MARKET, source, ignore=shutil.ignore_patterns("setup", ".codex-plugin"))
    previous = source / FOLDER
    manifest = previous / "plugin.json"
    metadata = json.loads(manifest.read_text(encoding="utf-8"))
    metadata["version"] = "0.0.0-test.1"
    metadata["extensions"]["com.openai"].pop("onboardingSkill")
    manifest.write_text(json.dumps(metadata), encoding="utf-8", newline="\n")
    (previous / BINARY).write_bytes(b"old executable fixture")
    (previous / "skills/discord/SKILL.md").write_text("# Old skill\n", encoding="utf-8", newline="\n")
    cli("marketplace", "add", str(source))
    old = cli("add", PLUGIN)
    assert old["version"] == metadata["version"]
    assert Path(old["installedPath"]).resolve().is_relative_to(home)
    assert (Path(old["installedPath"]) / BINARY).read_bytes() == b"old executable fixture"
    assert not (Path(old["installedPath"]) / "skills/setup").exists()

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
    check_installed_plugin(codex, base, env, source)

    cli("remove", PLUGIN)
    assert not cli("list", "--marketplace", NAME)["installed"]
    cli("marketplace", "remove", NAME)


if __name__ == "__main__":
    profile = tempfile.TemporaryDirectory(prefix="guildrelay-codex-")
    try:
        verify(Path(profile.name).resolve())
    finally:
        # Windows can retain a handle on the test profile briefly after app-server exits.
        deadline = time.monotonic() + 5
        while True:
            try:
                profile.cleanup()
                break
            except PermissionError as error:
                if getattr(error, "winerror", None) != 32 or time.monotonic() >= deadline:
                    raise
                time.sleep(0.1)
    print(f"Verified Codex installation, upgrade to {VERSION}, listing, setup, tools and removal.")
