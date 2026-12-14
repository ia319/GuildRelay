"""Validate the release tag, prepare native packages and check the complete set."""

import argparse
from pathlib import Path
import shutil

from artifacts import ARCHES, LAUNCHERS, VERSION, archive_name, checksum, verify_archive
from signing import sign_archive


def prepare(source, output, system, sign):
    # Validate both native inputs before using release credentials.
    checked = {}
    for arch in ARCHES:
        path = source / archive_name(system, arch)
        checked[arch] = (path, verify_archive(path, system, arch))
    output.mkdir(parents=True, exist_ok=False)
    for arch, (path, member) in checked.items():
        target = output / path.name
        if sign:
            sign_archive(path, target, member, system)
        else:
            shutil.copyfile(path, target)
        target.with_suffix(".zip.sha256").write_text(checksum(target), encoding="utf-8", newline="\n")
        verify_archive(target, system, arch)


def check_set(folder):
    expected = set()
    for system in LAUNCHERS:
        for arch in ARCHES:
            path = folder / archive_name(system, arch)
            verify_archive(path, system, arch)
            expected.update((path, path.with_suffix(".zip.sha256")))
    if set(folder.iterdir()) != expected:
        raise ValueError("Unexpected files in release directory")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True)
    commands = parser.add_subparsers(dest="operation", required=True)
    commands.add_parser("check-tag")
    stage = commands.add_parser("prepare")
    stage.add_argument("system", choices=LAUNCHERS)
    stage.add_argument("--sign", action="store_true")
    commands.add_parser("verify")
    args = parser.parse_args()
    if args.tag != f"v{VERSION}":
        parser.error(f"Expected tag v{VERSION}")
    if args.operation == "prepare":
        prepare(Path("incoming"), Path("outgoing"), args.system, args.sign)
    elif args.operation == "verify":
        check_set(Path("outgoing"))
