"""Check the native binary and its exact marketplace contents offline."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import zipfile

root = Path(__file__).resolve().parents[1] / "target"
market = root / "marketplace"
platform, launcher, binary = {
    "win32": ("Windows", "GuildRelay.cmd", "guild-relay.exe"),
    "darwin": ("macOS", "GuildRelay.command", "guild-relay"),
    "linux": ("Linux", "GuildRelay.sh", "guild-relay"),
}[sys.platform]
archive = root / f"GuildRelay-{platform}.zip"
checksum = Path(str(archive) + ".sha256").read_text(encoding="utf-8").split()[0]
assert hashlib.sha256(archive.read_bytes()).hexdigest() == checksum
plugin = "plugins/guild-relay"
expected = {
    ".agents/plugins/marketplace.json", launcher,
    f"{plugin}/plugin.json", f"{plugin}/mcp.json",
    f"{plugin}/bin/{binary}", f"{plugin}/skills/discord/SKILL.md",
    f"{plugin}/schemas/observation.json", f"{plugin}/schemas/subscription.json",
}
with zipfile.ZipFile(archive) as package:
    assert sorted(package.namelist()) == sorted(expected)
    for name in expected:
        raw = package.read(name)
        assert raw == (market / name).read_bytes()
        if sys.platform != "win32" and name in (launcher, f"{plugin}/bin/{binary}"):
            assert package.getinfo(name).external_attr >> 16 & 0o111 == 0o111
        if name == f"{plugin}/bin/{binary}":
            continue
        text = raw.decode("utf-8")
        assert not text.startswith("\ufeff") and "\r" not in text
        if name.endswith(".json"):
            value = json.loads(text)
            assert isinstance(value, dict)
            if "/schemas/" in name:
                assert value["type"] == "object" and value["properties"] and value["required"]

manifest = json.loads((market / plugin / "mcp.json").read_text(encoding="utf-8"))
server = manifest["mcpServers"]["guild-relay"]
executable = server["command"].replace("${PLUGIN_ROOT}", str(market / plugin))
assert Path(executable) == market / plugin / "bin" / binary
env = {**os.environ, "GUILD_RELAY_HEADLESS": "1"}
env.pop("CODEX_THREAD_ID", None)
env.pop("GUILD_RELAY_READER", None)
packets = [
    {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25"}},
    {"id": 2, "method": "tools/list"},
    {"id": 3, "method": "resources/read", "params": {"uri": "ui://guild-relay/panel.html"}},
    {"id": 4, "method": "tools/call", "params": {"name": "guild_relay_panel"}},
]
wire = "".join(json.dumps({"jsonrpc": "2.0", **packet}) + "\n" for packet in packets)
output = subprocess.run([executable, *server["args"]], env=env, input=wire, check=True,
                        capture_output=True, encoding="utf-8", timeout=15)
assert not output.stderr, output.stderr
results = [json.loads(line)["result"] for line in output.stdout.splitlines()]
assert [tool["name"] for tool in results[1]["tools"]] == ["guild_relay", "guild_relay_panel"]
html = results[2]["contents"][0]["text"]
assert "ui/initialize" in html and "window.ipc" not in html
assert results[3]["structuredContent"]["reason"] == "headless_host"
print("Verified SHA-256, archive contents, MCP launch, panel and fallback.")
