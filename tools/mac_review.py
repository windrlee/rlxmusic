"""Stage a local default macOS .app for review. No installation or upload."""
import argparse
import csv
import hashlib
import os
import plistlib
import tempfile
import re
import shutil
import subprocess
import tomllib
import zipfile
from pathlib import Path


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def check_links(lines):
    links = []
    for line in lines:
        name = line.strip().split(" (compatibility version")[0]
        if not name.startswith(("/System/Library/", "/usr/lib/")) or ".." in Path(name).parts:
            raise ValueError("Non-system library requires separate review")
        links.append(name)
    if not links:
        raise ValueError("No linked libraries detected")
    return links


def app_files(app):
    expected = {
        "Contents/Info.plist", "Contents/MacOS/rlxmusic",
        "Contents/Resources/LICENSE", "Contents/Resources/NOTICE",
        "Contents/Resources/icon.icns", "Contents/Resources/ThirdPartyNotices.zip",
        "Contents/_CodeSignature/CodeResources", "Contents/Resources/Usage.txt",
    }
    files = {}
    for path in sorted(app.rglob("*")):
        if path.is_symlink() or not (path.is_dir() or path.is_file()):
            raise ValueError("Unexpected bundle entry")
        if path.is_file():
            files[path.relative_to(app).as_posix()] = hashlib.sha256(path.read_bytes()).hexdigest()
    if set(files) != expected:
        raise ValueError("Unexpected bundle contents")
    return files


def archive_app(app, archive):
    files = app_files(app)
    with zipfile.ZipFile(archive, "x") as z:
        for name in files:
            entry = zipfile.ZipInfo(app.name + "/" + name)
            entry.create_system = 3
            entry.external_attr = (0o100755 if name == "Contents/MacOS/rlxmusic" else 0o100644) << 16
            z.writestr(entry, (app / name).read_bytes(), compress_type=zipfile.ZIP_DEFLATED)
    with tempfile.TemporaryDirectory(dir=archive.parent) as tmp:
        subprocess.run(["ditto", "-x", "-k", archive, tmp], check=True)
        copy = Path(tmp) / app.name
        if app_files(copy) != files or not os.access(copy / "Contents/MacOS/rlxmusic", os.X_OK):
            raise ValueError("Archive round trip failed")
        subprocess.run(["plutil", "-lint", copy / "Contents/Info.plist"], check=True)
        subprocess.run(["codesign", "--verify", "--strict", "--deep", copy], check=True)
    return files


def stage(binary, destination):
    if destination.resolve().is_relative_to(Path.cwd()):
        raise ValueError("Use a fresh directory outside the candidate repository")
    arch = output("lipo", "-archs", binary)
    target = {"arm64": "aarch64-apple-darwin", "x86_64": "x86_64-apple-darwin"}[arch]
    links = check_links(output("otool", "-L", binary).splitlines()[1:])
    commands = output("otool", "-l", binary)
    sdk = re.findall(r"^\s+sdk (\d+(?:\.\d+)+)$", commands, re.MULTILINE)
    if len(sdk) != 1 or "cmd LC_RPATH" in commands:
        raise ValueError("Unexpected SDK or runtime search paths")
    data = binary.read_bytes()
    if re.search(rb"/(?:Users|home)/[^/\x00]+/|/private/var/folders/", data):
        raise ValueError("Machine path in executable. Build with path remapping.")
    for term in os.environ.get("PRIVATE_TERMS", "").splitlines():
        if term.strip() and term.casefold().encode() in data.lower():
            raise ValueError("Private term in executable")
    destination.mkdir(mode=0o700, exist_ok=False)
    app = destination / "RLxMusic Community.app"
    contents = app / "Contents"
    resources = contents / "Resources"
    resources.mkdir(parents=True)
    (contents / "MacOS").mkdir()
    exe = contents / "MacOS/rlxmusic"
    shutil.copyfile(binary, exe)
    exe.chmod(0o755)
    for path in ["LICENSE", "NOTICE", "assets/icon.icns"]:
        shutil.copy(path, resources)
    from desktop_notices import build, graph, inventory, license_pool, usage
    import json
    packages = json.loads(output("cargo", "metadata", "--offline", "--locked",
                                 "--all-features", "--format-version", "1"))["packages"]
    keys = graph(target)
    (resources / "Usage.txt").write_bytes(usage())
    archive = resources / "ThirdPartyNotices.zip"
    archive.write_bytes(build(target, keys, inventory("docs/dependencies.tsv"),
                              inventory("docs/sources.tsv"), license_pool(packages)))
    with zipfile.ZipFile(archive) as z:
        rows = csv.DictReader(z.read("docs/sources.tsv").decode().splitlines(), delimiter="\t")
        if {(r["package"],r["version"]) for r in rows} != keys or z.testzip():
            raise ValueError("Packaged notices do not match dependency graph")
    version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
    info = dict(CFBundleName=app.stem, CFBundleIdentifier="org.rlxmusic.community",
                CFBundleExecutable="rlxmusic", CFBundlePackageType="APPL",
                CFBundleShortVersionString=version.split("-")[0], CFBundleVersion="1",
                CFBundleIconFile="icon.icns", NSHighResolutionCapable=True, LSMinimumSystemVersion="12.0")
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    subprocess.run(["codesign", "--force", "--sign", "-", app], check=True)
    subprocess.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
    filename = f"RLxMusic-Community-{version}-macos-{arch}.zip"
    archive = destination / filename
    files = archive_app(app, archive)
    sha = hashlib.sha256(archive.read_bytes()).hexdigest()
    (destination / "SHA256SUMS").write_text(f"{sha}  {filename}\n")
    report = dict(target=target, files=files, libraries=links, package_count=len(keys),
                  version=version, sdk=sdk[0], archive=filename, sha256=sha,
                  signature="ad-hoc", notarized=False, mode="default",
                  binary_input=hashlib.sha256(data).hexdigest())
    (destination / "audit.json").write_text(json.dumps(report, indent=2))
    print(target, len(files), "files,", len(links), "system links, local signature verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    stage(args.binary, args.destination)
