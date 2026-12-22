#!/usr/bin/env python3
"""Version validation and Linux desktop packaging; uses Python's standard library."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]
SEMVER = re.compile(
    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-((?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
    r"(?:\.(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*))*))?$"
)


def metadata(root, tag=None):
    cargo = tomllib.loads((root / "Cargo.toml").read_text())
    app = json.loads((root / "nsh.json").read_text())
    version = cargo["package"]["version"]
    match = SEMVER.fullmatch(version)
    if not match:
        raise ValueError("Package version must be SemVer without build metadata")
    if app["version"] != version:
        raise ValueError("Cargo.toml and nsh.json versions must match")
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"Release tag must match the package version: v{version}")
    return {"version": version, "prerelease": str(bool(match[4])).lower(), "id": app["id"]}


def verify_binary(path, arch):
    data = path.read_bytes()
    machine = {"x64": 62, "arm64": 183}[arch]
    if (len(data) < 64 or data[:6] != b"\x7fELF\x02\x01"
            or struct.unpack_from("<H", data, 18)[0] != machine):
        raise ValueError(f"Expected a 64-bit little-endian ELF executable for {arch}")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def make_tar(directory, output, executable):
    with tarfile.open(output, "w:gz") as archive:
        archive.add(directory, arcname=directory.name)
    with tarfile.open(output) as archive:
        archived = archive.extractfile(executable.relative_to(directory.parent).as_posix()).read()
    if hashlib.sha256(archived).hexdigest() != digest(executable):
        raise ValueError("Archived executable differs from the staged executable")


def install_linux_desktop(root, destination):
    """Stage desktop integration under a share directory (system or portable)."""
    app_id = metadata(root)["id"]
    desktop = destination / "applications" / f"{app_id}.desktop"
    desktop.parent.mkdir(parents=True, exist_ok=True)
    desktop.write_text(
        "[Desktop Entry]\nType=Application\nName=Pomoterra\n"
        "Comment=Pomodoro focus timer\nExec=pomoterra\nTerminal=false\n"
        f"Icon={app_id}\nCategories=Utility;Clock;\nStartupWMClass={app_id}\n"
    )
    icons = destination / "icons/hicolor"
    for folder, source in (
        ("scalable", root / ".github/assets/logo.svg"),
        ("256x256", root / "assets/icons/pomoterra.png"),
    ):
        target = icons / folder / "apps" / f"{app_id}{source.suffix}"
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)


def make_deb(root, work, source, output, version, arch):
    package = work / "deb"
    binary = package / "usr/bin/pomoterra"
    binary.parent.mkdir(parents=True)
    shutil.copy2(source, binary)
    binary.chmod(0o755)
    docs = package / "usr/share/doc/pomoterra"
    docs.mkdir(parents=True)
    shutil.copy2(root / "THIRD_PARTY_NOTICES.md", docs)
    install_linux_desktop(root, package / "usr/share")
    # Let the native runner resolve exact shared-library package requirements.
    debian = work / "debian"
    debian.mkdir()
    (debian / "control").write_text(
        "Source: pomoterra\nSection: utils\nPriority: optional\n"
        "Maintainer: Pomoterra contributors <noreply@users.noreply.github.com>\n\n"
        "Package: pomoterra\nArchitecture: any\nDescription: Pomodoro focus timer\n"
    )
    result = subprocess.check_output(
        ["dpkg-shlibdeps", "-O", "-e", str(binary)], cwd=work, text=True
    )
    dependencies = next(line.split("=", 1)[1] for line in result.splitlines()
                        if line.startswith("shlibs:Depends="))
    control = package / "DEBIAN"
    control.mkdir()
    # Debian orders ~ prereleases before their corresponding stable version.
    deb_version = version.replace("-", "~", 1)
    (control / "control").write_text(
        f"Package: pomoterra\nVersion: {deb_version}\n"
        f"Architecture: {'amd64' if arch == 'x64' else 'arm64'}\n"
        "Maintainer: Pomoterra contributors <noreply@users.noreply.github.com>\n"
        f"Depends: {dependencies}\nSection: utils\nPriority: optional\n"
        "Description: Pomodoro focus timer with profiles and session history\n"
    )
    subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(package), str(output)], check=True)
    extracted = work / "verify-deb"
    subprocess.run(["dpkg-deb", "--extract", str(output), str(extracted)], check=True)
    if digest(extracted / "usr/bin/pomoterra") != digest(source):
        raise ValueError("Debian package executable differs from the build output")


def package(root, target, arch):
    version = metadata(root)["version"]
    name = f"pomoterra-{version}-linux-{arch}"
    source = root / "target" / target / "release" / "nsh-app-pomoterra"
    verify_binary(source, arch)
    dist = root / "dist"
    dist.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as temporary:
        work = Path(temporary)
        stage = work / name
        stage.mkdir()
        shutil.copy2(root / "THIRD_PARTY_NOTICES.md", stage)
        executable = stage / "pomoterra"
        shutil.copy2(source, executable)
        if digest(source) != digest(executable):
            raise ValueError("Staged executable differs from the build output")
        executable.chmod(0o755)
        install_linux_desktop(root, stage / "share")
        archive = dist / f"{name}.tar.gz"
        make_tar(stage, archive, executable)
        deb = dist / f"{name}.deb"
        make_deb(root, work, source, deb, version, arch)
        for path in (deb, archive):
            (dist / f"{path.name}.sha256").write_text(f"{digest(path)}  {path.name}\n")
            print(f"Packaged {path.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    meta = commands.add_parser("metadata")
    meta.add_argument("--tag")
    pack = commands.add_parser("package")
    pack.add_argument("--target", required=True)
    pack.add_argument("--arch", choices=["x64", "arm64"], required=True)
    args = parser.parse_args()
    if args.command == "metadata":
        for key, value in metadata(ROOT, args.tag).items():
            print(f"{key}={value}")
    else:
        package(ROOT, args.target, args.arch)


if __name__ == "__main__":
    main()
