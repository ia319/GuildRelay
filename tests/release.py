"""Offline integrity checks. Binary headers are fixtures, not executable builds."""

import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))

import artifacts
import release
import signing


def fixture(directory, system, arch, *, version=artifacts.VERSION, machine=None, setup="./skills/setup/SKILL.md",
            extra_env=None):
    windows = system == "windows"
    arm = (machine or arch) == "aarch64"
    if windows:
        data = b"MZ" + bytes(58) + b"\x40\0\0\0PE\0\0" + (b"\x64\xaa" if arm else b"\x64\x86")
    elif system == "linux":
        data = b"\x7fELF\x02\x01" + bytes(12) + (b"\xb7\0" if arm else b"\x3e\0")
    else:
        data = b"\xcf\xfa\xed\xfe" + (b"\x0c" if arm else b"\x07") + b"\x00\x00\x01"
    path = directory / artifacts.archive_name(system, arch)
    plugin = "plugins/guild-relay/"
    with ZipFile(path, "w") as package:
        package.writestr(plugin + "bin/guild-relay" + (".exe" if windows else ""), data)
        package.writestr(plugin + "plugin.json", json.dumps({
            "name": "guild-relay", "version": version,
            "extensions": {"com.openai": {"onboardingSkill": setup}},
        }))
        server = {"type": "stdio", "command": "./bin/guild-relay" + (".exe" if windows else ""), "args": ["mcp"]}
        package.writestr(plugin + "mcp.json", json.dumps({"mcpServers": {"guild-relay": server}}))
        overlay = artifacts.desktop_overlay(server)
        if extra_env:
            overlay["mcpServers"]["guild-relay"]["env_vars"] = [*artifacts.DESKTOP_ENV, extra_env]
        package.writestr(plugin + ".codex-plugin/plugin.json", json.dumps(overlay))
        for name in ("LICENSE", "THIRD-PARTY-NOTICES.txt", "skills/discord/SKILL.md",
                     "skills/setup/SKILL.md", "skills/setup/agents/openai.yaml",
                     "assets/logo.svg", "assets/logo-dark.svg",
                     "schemas/observation.json", "schemas/subscription.json"):
            package.writestr(plugin + name, "fixture")
        package.writestr(artifacts.LAUNCHERS[system], "fixture")
        package.writestr(".agents/plugins/marketplace.json", "fixture")
    path.with_suffix(".zip.sha256").write_text(artifacts.checksum(path), encoding="utf-8", newline="\n")
    return path


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory(prefix="guildrelay-artifacts-")
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name)

    def test_all_native_pairs_and_only_release_files(self):
        for system in ("windows", "macos", "linux"):
            for arch in ("x86_64", "aarch64"):
                fixture(self.root, system, arch)
        release.check_set(self.root)
        (self.root / "extra").write_text("unrelated", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Unexpected files"):
            release.check_set(self.root)

    def test_bad_digest_stops_before_signing(self):
        fixture(self.root, "windows", "x86_64")
        bad = fixture(self.root, "windows", "aarch64")
        bad.write_bytes(bad.read_bytes() + b"tampered")
        with patch.object(release, "sign_archive") as signer, self.assertRaisesRegex(ValueError, "checksum"):
            release.prepare(self.root, self.root / "out", "windows", True)
        signer.assert_not_called()

    def test_a_valid_digest_cannot_redirect_setup_to_the_routine_skill(self):
        path = fixture(self.root, "linux", "aarch64", setup="./skills/discord/SKILL.md")
        with self.assertRaisesRegex(ValueError, "onboarding skill"):
            artifacts.verify_archive(path, "linux", "aarch64")

    def test_desktop_overlay_cannot_import_an_ambient_identity(self):
        path = fixture(self.root, "windows", "x86_64", extra_env="CODEX_THREAD_ID")
        with self.assertRaisesRegex(ValueError, "desktop server"):
            artifacts.verify_archive(path, "windows", "x86_64")

    def test_valid_checksum_cannot_hide_wrong_target_version_or_extra_file(self):
        for override in ({"version": "9.9.9"}, {"machine": "x86_64"}, {}):
            with self.subTest(override=override):
                path = fixture(self.root, "linux", "aarch64", **override)
                if not override:
                    with ZipFile(path, "a") as package:
                        package.writestr("unrelated", "not allowed")
                    path.with_suffix(".zip.sha256").write_text(
                        artifacts.checksum(path), encoding="utf-8", newline="\n")
                with self.assertRaises(ValueError):
                    artifacts.verify_archive(path, "linux", "aarch64")

    def test_signing_failure_never_falls_back_to_unsigned(self):
        for arch in artifacts.ARCHES:
            fixture(self.root, "macos", arch)
        out = self.root / "out"
        with patch.object(release, "sign_archive", side_effect=RuntimeError), self.assertRaises(RuntimeError):
            release.prepare(self.root, out, "macos", True)
        self.assertFalse(list(out.iterdir()))

    def test_checksum_covers_signed_bytes(self):
        for arch in artifacts.ARCHES:
            fixture(self.root, "windows", arch)
        out = self.root / "out"

        def append_signature(path, directory):
            path.write_bytes(path.read_bytes() + b"sample signature")

        with patch.object(signing.sys, "platform", "win32"), patch.object(signing, "sign_windows", append_signature):
            release.prepare(self.root, out, "windows", True)
        for path in out.glob("*.zip"):
            self.assertNotEqual(artifacts.checksum(path), artifacts.checksum(self.root / path.name))
            self.assertEqual(path.with_suffix(".zip.sha256").read_text(encoding="utf-8"), artifacts.checksum(path))

    def test_signer_errors_do_not_echo_arguments(self):
        with self.assertRaises(RuntimeError) as error:
            signing.run_tool(sys.executable, "-c", "raise SystemExit(1)", "secret fixture")
        self.assertNotIn("secret fixture", str(error.exception))

    def test_notarization_requires_explicit_acceptance(self):
        env = {"APPLE_API_KEY_BASE64": "dGVzdA==", "APPLE_KEY_ID": "example", "APPLE_ISSUER_ID": "example"}
        with patch.dict(signing.os.environ, env), patch.object(signing, "run_tool") as submit:
            submit.return_value = '{"status":"Invalid"}'
            with self.assertRaises(RuntimeError):
                signing.notarize(self.root / "example.zip", self.root)
            submit.return_value = '{"status":"Accepted"}'
            signing.notarize(self.root / "example.zip", self.root)

    def test_missing_signing_credentials_are_rejected(self):
        with patch.dict(signing.os.environ, {}, clear=True), self.assertRaisesRegex(ValueError, "WINDOWS_PFX"):
            signing.decode_file("WINDOWS_PFX_BASE64", self.root / "key.pfx")
        with patch.dict(signing.os.environ, {}, clear=True), self.assertRaisesRegex(ValueError, "MACOS_SIGNING"):
            with signing.apple_identity(self.root):
                self.fail("Missing Developer ID was accepted")

    def test_tag_must_match_cargo_before_build_or_release(self):
        for name, command in (("package.py", []), ("release.py", ["check-tag"])):
            result = subprocess.run([sys.executable, "-B", artifacts.ROOT / "scripts" / name,
                                     "--tag", "v0.0.0-invalid", *command],
                                    capture_output=True, encoding="utf-8", cwd=self.root)
            self.assertEqual(result.returncode, 2)
            self.assertIn("Expected", result.stderr)


if __name__ == "__main__":
    unittest.main()
