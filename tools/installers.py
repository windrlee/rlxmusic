"""Wrap a verified default package in a native installer. Never uploads files."""
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from zipfile import ZipFile
from release_scope import verify_payload

TARGETS = {"macos-arm": "aarch64-apple-darwin", "macos-intel": "x86_64-apple-darwin",
           "windows": "x86_64-pc-windows-gnu", "linux": "x86_64-unknown-linux-gnu"}


def version():
    v = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", v):
        raise ValueError("Expected a three-part version")
    return v


def filenames(target, v):
    label = {"macos-arm": "macos-arm64", "macos-intel": "macos-x86_64",
             "linux": "linux-x86_64", "windows": "windows-x86_64"}[target]
    stem = f"RLxMusic-Community-{v}-{label}"
    suffix = {"windows": "-setup.exe", "linux": ".deb"}.get(target, ".dmg")
    return stem + ".zip", stem + suffix, stem + "-audit.json"


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def unpack(archive, report, root, target):
    prefix = "RLxMusic Community.app/" if target.startswith("macos") else "RLxMusic/"
    with ZipFile(archive) as z:
        expected = {prefix + name: value for name, value in report["files"].items()}
        if len(z.namelist()) != len(expected) or set(z.namelist()) != set(expected):
            raise ValueError("Unexpected archive contents")
        for name, value in expected.items():
            if ".." in Path(name).parts or "\\" in name or hashlib.sha256(z.read(name)).hexdigest() != value:
                raise ValueError("Invalid archive entry")
        if target.startswith("macos"):
            run("ditto", "-x", "-k", archive, root)
        else:
            z.extractall(root)
    return root / prefix


def deb(payload, root, output, v):
    pkg = root / "pkg"
    binary = pkg / "usr/bin/rlxmusic"
    binary.parent.mkdir(parents=True)
    shutil.copyfile(payload / "rlxmusic", binary)
    binary.chmod(0o755)
    doc = pkg / "usr/share/doc/rlxmusic-community"
    doc.mkdir(parents=True)
    for name in ("LICENSE", "NOTICE", "ThirdPartyNotices.zip", "README.txt"):
        shutil.copyfile(payload / name, doc / name)
    icon = pkg / "usr/share/icons/hicolor/256x256/apps/rlxmusic-community.png"
    icon.parent.mkdir(parents=True)
    shutil.copyfile("assets/icon.iconset/icon_256x256.png", icon)
    desktop = pkg / "usr/share/applications/rlxmusic-community.desktop"
    desktop.parent.mkdir(parents=True)
    desktop.write_text("[Desktop Entry]\nName=RLxMusic Community\nExec=rlxmusic\nIcon=rlxmusic-community\n"
                       "Type=Application\nCategories=AudioVideo;Audio;Player;\nTerminal=false\n")
    run("desktop-file-validate", desktop)
    (root / "debian").mkdir()
    (root / "debian/control").touch()
    deps = subprocess.check_output(["dpkg-shlibdeps", "-O", "-epkg/usr/bin/rlxmusic"],
                                   cwd=root, text=True)
    libraries = re.search(r"^shlibs:Depends=(.+)$", deps, re.M)
    if not libraries:
        raise ValueError("Cannot determine runtime dependencies")
    (pkg / "DEBIAN").mkdir()
    (pkg / "DEBIAN/control").write_text(
        f"Package: rlxmusic-community\nVersion: {v}\nArchitecture: amd64\n"
        "Maintainer: RLxMusic Contributors <contributors@users.noreply.github.com>\n"
        f"Depends: {libraries[1]}, libvulkan1, libxkbcommon0\nDescription: RLxMusic Community desktop player\n")
    run("dpkg-deb", "--build", "--root-owner-group", pkg, output)
    run("dpkg-deb", "--extract", output, root / "check")
    for item in (pkg / "usr").rglob("*"):
        if item.is_file() and sha(item) != sha(root / "check" / item.relative_to(pkg)):
            raise ValueError("Debian payload changed")


def build(target, folder):
    v = version()
    archive, installer, audit = [folder / n for n in filenames(target, v)]
    report = json.loads((folder / "audit.json").read_text(encoding="utf-8"))
    if (report["mode"], report["target"], report["version"], report["archive"], report["sha256"]) != (
            "default", TARGETS[target], v, archive.name, sha(archive)):
        raise ValueError("Package report does not match the requested target")
    if installer.exists() or audit.exists():
        raise FileExistsError("Use a fresh package directory")
    verify_payload(archive, target, current=True)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        payload = unpack(archive, report, root / "payload", target)
        if target.startswith("macos"):
            run("codesign", "--verify", "--strict", "--deep", payload)
            (payload.parent / "Applications").symlink_to("/Applications")
            run("hdiutil", "create", "-format", "UDZO", "-srcfolder", payload.parent,
                "-volname", "RLxMusic Community", installer)
            run("hdiutil", "verify", installer)
        elif target == "windows":
            for lib in report["libraries"]:
                if lib.lower().startswith(("libgcc_", "libstdc++", "libwinpthread")):
                    raise ValueError("Review MinGW runtime before bundling")
            run("makensis.exe", "/DINPUT=" + str(payload), "/DOUTPUT=" + str(installer),
                "/DVERSION=" + v, Path("tools/windows.nsi").resolve())
            with installer.open("rb") as f:
                if f.read(2) != b"MZ":
                    raise ValueError("Not a Windows installer")
        else:
            deb(payload, root, installer, v)
    report.update(installer=installer.name, installer_sha256=sha(installer),
                  commit=subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip())
    audit.write_text(json.dumps(report, indent=2, sort_keys=True), encoding="utf-8")


if __name__ == "__main__":
    build(sys.argv[1], Path(sys.argv[2]).resolve())
