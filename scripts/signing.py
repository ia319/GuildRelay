"""Sign a verified GuildRelay executable on an isolated native signing runner."""

import base64
from contextlib import contextmanager
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import sys
import tempfile
import zipfile


def run_tool(*command):
    # Some platform tools accept certificate passwords only as arguments.
    # Never include their arguments or unfiltered output in the workflow log.
    env = {k: v for k, v in os.environ.items() if not k.startswith(("WINDOWS_", "MACOS_", "APPLE_"))}
    result = subprocess.run(command, env=env, capture_output=True, encoding="utf-8", errors="replace")
    if result.returncode:
        raise RuntimeError(f"{Path(command[0]).name} failed (exit {result.returncode})")
    return result.stdout


def secret(name):
    value = os.environ.get(name)
    if not value:
        raise ValueError(f"Signing requires {name}")
    return value


def decode_file(name, path):
    content = base64.b64decode("".join(secret(name).split()), validate=True)
    if not content:
        raise ValueError(f"Empty signing material: {name}")
    path.write_bytes(content)
    return path


def sign_windows(executable, folder):
    tool = shutil.which("signtool.exe")
    if not tool:
        sdk = Path(os.environ["ProgramFiles(x86)"]) / "Windows Kits/10/bin"
        tool = max(sdk.glob("10.*/x64/signtool.exe"), default=None)
    if not tool:
        raise RuntimeError("Install SignTool from the Windows SDK")
    certificate = decode_file("WINDOWS_PFX_BASE64", folder / "publisher.pfx")
    run_tool(tool, "sign", "/fd", "SHA256", "/tr", "http://timestamp.digicert.com",
             "/td", "SHA256", "/f", certificate, "/p", secret("WINDOWS_PFX_PASSWORD"), executable)
    run_tool(tool, "verify", "/pa", "/all", "/tw", executable)


@contextmanager
def apple_identity(folder):
    identity = secret("MACOS_SIGNING_IDENTITY")
    if not identity.startswith("Developer ID Application: "):
        raise ValueError("Use a Developer ID Application certificate")
    certificate = decode_file("MACOS_P12_BASE64", folder / "publisher.p12")
    password = secrets.token_hex(32)
    keychain = folder / "signing.keychain-db"
    run_tool("security", "create-keychain", "-p", password, keychain)
    try:
        run_tool("security", "unlock-keychain", "-p", password, keychain)
        run_tool("security", "import", certificate, "-k", keychain, "-f", "pkcs12",
                 "-P", secret("MACOS_P12_PASSWORD"), "-T", "/usr/bin/codesign")
        run_tool("security", "set-key-partition-list", "-S", "apple-tool:,apple:", "-s",
                 "-k", password, keychain)
        yield keychain, identity
    finally:
        run_tool("security", "delete-keychain", keychain)


def notarize(archive, folder):
    key = decode_file("APPLE_API_KEY_BASE64", folder / "notary.p8")
    response = run_tool("xcrun", "notarytool", "submit", archive, "--wait", "--key", key,
                        "--key-id", secret("APPLE_KEY_ID"), "--issuer", secret("APPLE_ISSUER_ID"),
                        "--output-format", "json")
    if json.loads(response)["status"] != "Accepted":
        raise RuntimeError("Apple did not accept the submitted archive")


def sign_archive(source, destination, member, system):
    """Sign only the named executable. Never extract or run the rest of the input ZIP."""
    if (system, sys.platform) not in {("windows", "win32"), ("macos", "darwin")}:
        raise ValueError("Sign on the matching native runner")
    with tempfile.TemporaryDirectory(prefix="guildrelay-sign-") as directory:
        folder = Path(directory)
        executable = folder / Path(member).name
        with zipfile.ZipFile(source) as original:
            executable.write_bytes(original.read(member))
            if system == "windows":
                sign_windows(executable, folder)
            else:
                executable.chmod(0o755)
                with apple_identity(folder) as (keychain, identity):
                    run_tool("codesign", "--force", "--timestamp", "--options", "runtime",
                             "--keychain", keychain, "--sign", identity, executable)
                run_tool("codesign", "--verify", "--strict", executable)
            with zipfile.ZipFile(destination, "w") as signed:
                for entry in original.infolist():
                    data = executable.read_bytes() if entry.filename == member else original.read(entry)
                    signed.writestr(entry, data)
        if system == "macos":
            notarize(destination, folder)
