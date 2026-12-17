"""Check the native binary and its exact marketplace contents offline."""
import base64
import hashlib
import json
import os
from pathlib import Path
import platform
import subprocess
import sys
import tomllib
import xml.etree.ElementTree as ET
import zipfile

root = Path(__file__).resolve().parents[1] / "target"
market = root / "marketplace"
system, launcher, binary = {
    "win32": ("windows", "GuildRelay.cmd", "guild-relay.exe"),
    "darwin": ("macos", "GuildRelay.command", "guild-relay"),
    "linux": ("linux", "GuildRelay.sh", "guild-relay"),
}[sys.platform]
version = tomllib.loads((root.parent / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
machine = platform.machine().lower()
arch = {"amd64": "x86_64", "arm64": "aarch64"}.get(machine, machine)
archive = root / "dist" / f"GuildRelay-{version}-{system}-{arch}.zip"
checksum = archive.with_suffix(".zip.sha256").read_text(encoding="utf-8")
assert checksum == f"{hashlib.sha256(archive.read_bytes()).hexdigest()}  {archive.name}\n"
plugin = "plugins/guild-relay"
expected = {
    ".agents/plugins/marketplace.json", launcher,
    f"{plugin}/LICENSE", f"{plugin}/plugin.json", f"{plugin}/mcp.json",
    f"{plugin}/.codex-plugin/plugin.json",
    f"{plugin}/THIRD-PARTY-NOTICES.txt",
    f"{plugin}/assets/logo.svg", f"{plugin}/assets/logo-dark.svg",
    f"{plugin}/bin/{binary}", f"{plugin}/skills/discord/SKILL.md",
    f"{plugin}/skills/setup/SKILL.md", f"{plugin}/skills/setup/agents/openai.yaml",
    f"{plugin}/schemas/observation.json", f"{plugin}/schemas/subscription.json",
}


def check_listing(package):
    metadata = json.loads(package.read(f"{plugin}/plugin.json").decode("utf-8"))
    index = json.loads(package.read(".agents/plugins/marketplace.json").decode("utf-8"))
    extension = metadata["extensions"]["com.openai"]
    assert extension["onboardingSkill"] == "./skills/setup/SKILL.md"
    interface = extension["interface"]
    assert metadata["version"] == version and metadata["license"] == "MIT"
    assert interface["developerName"] == metadata["author"]["name"]
    assert interface["category"].strip() and interface["category"] == index["plugins"][0]["category"]
    for field, limit in (("displayName", 30), ("shortDescription", 30), ("longDescription", 4000),
                         ("developerName", 80)):
        assert 0 < len(interface[field].strip()) <= limit, field
    capabilities = interface["capabilities"]
    assert isinstance(capabilities, list) and 0 < len(capabilities) <= 20
    assert all(0 < len(item.strip()) <= 120 for item in capabilities)
    prompts = interface["defaultPrompt"]
    assert isinstance(prompts, list) and len(set(prompts)) == len(prompts) == 3
    assert all(0 < len(item.strip()) <= 128 and "@" not in item for item in prompts)
    for suffix, fill in (("", "#141414"), ("Dark", "#ffffff")):
        assert interface["brandColor" + suffix].lower() == fill
        for field in ("logo", "composerIcon"):
            path = interface[field + suffix]
            assert path.startswith("./assets/")
            icon = ET.fromstring(package.read(f"{plugin}/{path[2:]}").decode("utf-8"))
            assert icon.get("fill") == fill
            assert icon.get("viewBox") == "0 0 1024 1024"
            assert icon.find("{http://www.w3.org/2000/svg}path") is not None
            assert icon.find("{http://www.w3.org/2000/svg}style") is None


with zipfile.ZipFile(archive) as package:
    assert sorted(package.namelist()) == sorted(expected)
    check_listing(package)
    for name in expected:
        raw = package.read(name)
        assert raw == (market / name).read_bytes()
        if sys.platform != "win32" and name in (launcher, f"{plugin}/bin/{binary}"):
            assert package.getinfo(name).external_attr >> 16 & 0o111 == 0o111
        if name == f"{plugin}/bin/{binary}":
            continue
        text = raw.decode("utf-8")
        assert not text.startswith("\ufeff") and "\r" not in text
        if name == f"{plugin}/LICENSE":
            assert text == (root.parent / "LICENSE").read_text(encoding="utf-8")
        if name.startswith(f"{plugin}/skills/"):
            source = root.parent / "plugins/codex" / name.removeprefix(f"{plugin}/")
            assert text.strip() and text == source.read_text(encoding="utf-8")
        if name == f"{plugin}/THIRD-PARTY-NOTICES.txt":
            assert all(value in text for value in (
                "sqlcipher-src ", "ZETETIC LLC", "openssl/LICENSE.txt", "Apache License",
                "ring ", "LICENSE-BoringSSL", "webpki-roots ", "Community Data License Agreement",
            ))
            if sys.platform == "win32":
                assert "Microsoft.Web.WebView2" in text and "Bill Avery" in text
            else:
                assert "option-ext " in text and "crates.io/api/v1/crates/option-ext/" in text
        if name.endswith(".json"):
            value = json.loads(text)
            assert isinstance(value, dict)
            if "/schemas/" in name:
                assert value["type"] == "object" and value["properties"] and value["required"]

manifest = json.loads((market / plugin / "mcp.json").read_text(encoding="utf-8"))
server = manifest["mcpServers"]["guild-relay"]
assert server["command"] == f"./bin/{binary}"
overlay = json.loads((market / plugin / ".codex-plugin/plugin.json").read_text(encoding="utf-8"))
assert overlay["version"] == version
desktop = overlay["mcpServers"]["guild-relay"]
paths = desktop.pop("env_vars")
assert desktop == server
assert {"CODEX_APP_TOOLS_PIPE_PATH", "CODEX_MCP_NODE_PATH"}.issubset(paths)
assert "CODEX_THREAD_ID" not in paths and "GUILD_RELAY_READER" not in paths
executable = market / plugin / server["command"]
if sys.platform == "linux":
    libraries = subprocess.check_output(["readelf", "-d", executable], encoding="utf-8")
    assert "libdbus-1.so" in libraries
assert subprocess.check_output([executable, "--version"], encoding="utf-8").strip() == f"GuildRelay {version}"
env = {**os.environ, "GUILD_RELAY_HEADLESS": "1"}
env.pop("CODEX_THREAD_ID", None)
env.pop("GUILD_RELAY_READER", None)


def call_server(requests, environment):
    packets = [{"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}}, *requests]
    wire = "".join(json.dumps({"jsonrpc": "2.0", **packet}) + "\n" for packet in packets)
    output = subprocess.run([executable, *server["args"]], env=environment, input=wire, check=True,
                            capture_output=True, encoding="utf-8", timeout=15)
    assert not output.stderr, output.stderr
    replies = [json.loads(line) for line in output.stdout.splitlines()]
    assert [reply["id"] for reply in replies] == [packet["id"] for packet in packets]
    assert replies[0]["result"]["serverInfo"]["version"] == version
    return [reply["result"] for reply in replies[1:]]


tools, panel, fallback = call_server([
    {"id": 2, "method": "tools/list"},
    {"id": 3, "method": "resources/read", "params": {"uri": f"ui://guild-relay/{version}/panel.html"}},
    {"id": 4, "method": "tools/call", "params": {"name": "guild_relay_panel", "arguments": {}}},
], env)
assert [tool["name"] for tool in tools["tools"]] == ["guild_relay", "guild_relay_panel", "guild_relay_manager"]
panel_tool = tools["tools"][1]
assert panel_tool["_meta"]["ui"]["resourceUri"] == panel["contents"][0]["uri"]
assert panel_tool["_meta"]["openai/ui"]["entrypoints"] == [{"type": "thread"}]
manager = tools["tools"][2]
assert manager["_meta"]["openai/ui"]["entrypoints"] == [{"type": "global"}]
assert manager["_meta"]["ui"]["visibility"] == ["app"]
assert manager["_meta"]["ui"]["resourceUri"] == f"ui://guild-relay/{version}/manager.html"
manager_page, = call_server([{"id": 2, "method": "resources/read",
                              "params": {"uri": manager["_meta"]["ui"]["resourceUri"]}}], env)
for view, page in [("global", manager_page), ("thread", panel)]:
    bundle = page["contents"][0]["text"]
    assert f'global: "{view}"' in bundle
    for script in ("conditions.js", "review.js", "editor.js", "app.js"):
        assert (root.parent / "ui" / script).read_text(encoding="utf-8") in bundle, script
    assert "window.ipc" not in bundle and 'type="password"' not in bundle
scheme, icon = panel_tool["icons"][0]["src"].split(",", 1)
assert scheme == "data:image/svg+xml;base64"
assert base64.b64decode(icon, validate=True) == (root.parent / "assets/guild-relay.svg").read_bytes()
html = panel["contents"][0]["text"]
assert "ui/initialize" in html and "window.ipc" not in html
assert f'version: "{version}"' in html and "__GUILD_RELAY_VERSION__" not in html
assert html.count((root.parent / "assets/guild-relay.svg").read_text(encoding="utf-8")) == 2
assert fallback["structuredContent"]["reason"] == "headless_host"


def relay_calls(requests, environment, *, thread=None):
    meta = {"threadId": thread} if thread else {}
    calls = [{"id": i, "method": "tools/call", "params": {"name": "guild_relay", "_meta": meta, "arguments": args}}
             for i, args in enumerate(requests, start=2)]
    return [result["structuredContent"] for result in call_server(calls, environment)]


status, = relay_calls([{"op": "status"}], env)
assert status["reason"] == "missing_host_identity"

skill = (market / plugin / "skills/discord/SKILL.md").read_text(encoding="utf-8")
operations = tools["tools"][0]["inputSchema"]["properties"]["op"]["enum"]
queries = [{"op": "guilds"}, {"op": "channels", "guild": "3"},
           {"op": "threads", "guild": "3", "channel": "9"}]
for query in queries:
    assert query["op"] in operations and f"`{query['op']}`" in skill

# An invalid profile ID keeps the enabled path offline and out of the credential store.
env.update(CODEX_THREAD_ID="stale", GUILD_RELAY_BOT_ID="invalid")
status, window, preview = relay_calls([
    {"op": "status"}, {"op": "open_local"},
    {"op": "preview", "link": "https://discord.com/channels/3/9"},
], env, thread="example")
assert status["reason"] == "invalid_bot_id" and status["next_action"] == "check_launcher"
assert window["reason"] == "headless_host"
assert preview["status"] == "preview" and preview["access_checked"] is False
assert preview["spec"]["conversation"] == "example" and "request_id" not in preview
for setting, reason in [("0", "discovery_disabled"), ("1", "invalid_bot_id")]:
    env["GUILD_RELAY_DISCOVERY"] = setting
    answers = relay_calls(queries, env, thread="example")
    assert [reply["reason"] for reply in answers] == [reason] * len(queries)
print("Verified SHA-256, package contents, listing, setup, offline preview, panel and discovery permissions.")
