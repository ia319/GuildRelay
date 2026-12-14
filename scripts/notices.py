"""Collect license texts for Cargo's actual build, including native libraries."""

from collections import defaultdict
import hashlib
import json
from pathlib import Path
import tomllib

LICENSES = Path(__file__).resolve().parent / "licenses"

# These crates omit license files from their archives. Match the reviewed
# upstream revision in .cargo_vcs_info.json rather than guessing by SPDX ID.
UPSTREAM = {
    "b4167b582b2f75f9a1be75495c41b765344fd03c": "objc2",
    "8852b424193ca41602281b3d7540d7c8ed51e49a": "objc2",
    "cc80e4a0a90d499b677fdf7743699b4b3a43a989": "dlopen2",
    "d7d2fa23ceaa5e6096c923b081040e5d81b3b9df": "objc2",
    "7b1abfd750a2cacaea71d6a56ecfb83cb7de560b": "objc2",
    "8d214f5477365ffcbcbb7de058c86ed9a518efb7": "objc2",
    "edc2caf886175ccaebe86078c9cfe1ae2a187328": "webview2-rs",
    "dffa41a8a46d3f5565eefbff2de57d38d399f158": "webview2-rs",
}
EXTRA = {
    "openssl-src": ("openssl/LICENSE.txt",),
    "sqlcipher-src": ("sqlcipher/LICENSE-sqlcipher", "sqlcipher/LICENSE-libtomcrypt"),
    "ring": ("third_party/fiat/LICENSE", "src/polyfill/once_cell/LICENSE-APACHE",
             "src/polyfill/once_cell/LICENSE-MIT"),
}
# Both static loaders were matched byte for byte to Microsoft's NuGet package.
LOADERS = {
    "x64": "89c6b872783b8f6c3cedbff618adb42082d455c615453ae10cfc753f1e8f25d8",
    "arm64": "4a1ca4b518337c508aa0d778b220c6e59558fce21f4fd0d79a6ea944dd9d5208",
}


def license_files(folder, name):
    files = sorted(p for p in folder.iterdir() if p.is_file()
                   and p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE")))
    if not files:
        vcs = folder / ".cargo_vcs_info.json"
        revision = json.loads(vcs.read_text(encoding="utf-8"))["git"]["sha1"] if vcs.exists() else None
        if revision not in UPSTREAM:
            raise ValueError(f"Review missing license text for {name}")
        files.append(LICENSES / (UPSTREAM[revision] + ".txt"))
    if name == "webview2-com-sys":
        for arch, expected in LOADERS.items():
            loader = folder / arch / "WebView2LoaderStatic.lib"
            if hashlib.sha256(loader.read_bytes()).hexdigest() != expected:
                raise ValueError(f"Review the {arch} WebView2 SDK license before packaging")
        files.append(LICENSES / "WebView2-1.0.3800.47.txt")
    files.extend(folder / path for path in EXTRA.get(name, ()))
    return files


def notices(manifests):
    """Group identical texts while preserving package names, versions and attributions."""
    inventory = []
    texts = defaultdict(list)
    for manifest in manifests:
        info = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        name, version = info["name"], info["version"]
        package = f"{name} {version}"
        source = f"https://crates.io/api/v1/crates/{name}/{version}/download"
        license_id = info.get("license") or info["license-file"]
        attribution = ", ".join(info.get("authors", [])) or info.get("repository", "")
        inventory.append(f"{package} | {license_id} | {attribution}\nSource: {source}")
        for path in license_files(manifest.parent, name):
            label = path.relative_to(manifest.parent if path.is_relative_to(manifest.parent) else LICENSES)
            text = path.read_text(encoding="utf-8-sig").strip()
            if not text:
                raise ValueError(f"Empty license for {package}: {label}")
            texts[text].append(f"{package} / {label.as_posix()}")
        if name == "sqlcipher-src":
            header = (manifest.parent / "sqlcipher/sqlite3.h").read_text(encoding="utf-8")
            blessing, marker, _ = header.partition("**********")
            if not marker or "blessing" not in blessing:
                raise ValueError("Review SQLite's license header")
            texts[blessing.strip() + "\n*/"].append(f"{package} / sqlcipher/sqlite3.h")
    if not inventory:
        raise ValueError("Cargo reported no third-party packages")
    sections = ["GuildRelay third-party notices",
                "The following packages participated in this build, including build tools.\n"
                "Source links point to the exact upstream archives, including any MPL-2.0 sources.",
                *sorted(inventory)]
    for owners, text in sorted((sorted(owners), text) for text, owners in texts.items()):
        sections.extend(["-" * 72, "\n".join(owners), text])
    return "\n\n".join(sections) + "\n"
