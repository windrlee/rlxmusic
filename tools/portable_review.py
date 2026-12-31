"""Build a local Windows or Linux portable ZIP from a default release build."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tomllib
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

from desktop_notices import build, graph, inventory, license_pool, usage


def inspect_imports(target, output):
    if target == "windows":
        if not re.search(r"file format (?:pei-x86-64|coff-x86-64)", output, re.I):
            raise ValueError("Expected a 64-bit Windows executable")
        libs = re.findall(r"^\s*DLL Name:\s*(\S+)\s*$", output, re.M | re.I)
    elif target == "linux":
        if "file format elf64-x86-64" not in output:
            raise ValueError("Expected a 64-bit Linux executable")
        if re.search(r"^\s*(?:RPATH|RUNPATH)\s", output, re.M):
            raise ValueError("Review embedded library search paths")
        libs = re.findall(r"^\s*NEEDED\s+(\S+)\s*$", output, re.M)
    else:
        raise ValueError("Unknown target")
    if not libs or any(not re.fullmatch(r"[A-Za-z0-9_+.\-]+", lib) or ".." in lib for lib in libs):
        raise ValueError("Missing or unsafe runtime dependency list")
    return sorted(set(libs))


def portable_zip(destination, files, executable):
    if set(files) != {executable, "LICENSE", "NOTICE", "ThirdPartyNotices.zip", "README.txt"}:
        raise ValueError("Unexpected portable files")
    with ZipFile(destination, "x") as z:
        for name, data in sorted(files.items()):
            entry = ZipInfo("RLxMusic/" + name)
            entry.create_system = 3
            entry.external_attr = (0o100755 if name == executable else 0o100644) << 16
            z.writestr(entry, data, compress_type=ZIP_DEFLATED)
    with ZipFile(destination) as z:
        if z.testzip() or len(z.namelist()) != len(files):
            raise ValueError("Invalid portable archive")
        for name, data in files.items():
            member = z.getinfo("RLxMusic/" + name)
            if z.read(member) != data or bool(member.external_attr >> 16 & 0o111) != (name == executable):
                raise ValueError("Portable file verification failed")


def native_env(target, objdump):
    env = dict(os.environ, CARGO_NET_OFFLINE="true", LC_ALL="C")
    tools = ["cargo", "rustc", "gcc", objdump]
    if target == "windows":
        tools.append("windres")
        if "GPUI_SHADERS_DIR" not in env:
            root = Path(env.get("ProgramFiles(x86)", "C:/Program Files (x86)")) / "Windows Kits/10/bin"
            candidates = sorted(root.glob("*/x64/fxc.exe"))
            fxc = env.get("GPUI_FXC_PATH") or (str(candidates[-1]) if candidates else shutil.which("fxc"))
            if not fxc or not Path(fxc).is_file():
                raise ValueError("Missing Windows SDK x64 fxc.exe")
            env["GPUI_FXC_PATH"] = fxc
    else:
        tools.append("pkg-config")
    missing = [tool for tool in tools if not shutil.which(tool)]
    if missing:
        raise ValueError("Missing tools: " + ", ".join(missing))
    if target == "linux":
        subprocess.run(["pkg-config", "--print-errors", "--exists", "alsa", "fontconfig",
                        "xkbcommon", "wayland-client", "xcb", "openssl"], env=env, check=True)
    if not env.get("CARGO_ENCODED_RUSTFLAGS") and not env.get("RUSTFLAGS"):
        env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(
            ["--remap-path-prefix=" + str(Path.home()) + "=/build",
             "--remap-path-prefix=" + str(Path.cwd()) + "=/src"])
    return env


def shader_evidence(folder, source, binary):
    sha = hashlib.sha256(source.replace(b"\r", b"")).hexdigest()
    if (folder / "shaders.sha256").read_text().strip() != sha:
        raise ValueError("D3D shader source mismatch")
    result = {}
    for module in ("quad", "opaque_quad", "shadow", "path_tile", "underline",
                   "monochrome_sprite", "subpixel_sprite", "polychrome_sprite"):
        for stage in ("vs", "ps"):
            name = f"{module}_{stage}.cso"
            data = (folder / name).read_bytes()
            if not data.startswith(b"DXBC") or len(data) < 32 or data not in binary:
                raise ValueError("Missing or invalid embedded D3D shader: " + name)
            result[name] = hashlib.sha256(data).hexdigest()
    return {"hlsl": sha, "embedded": result}


def stage(target, destination, objdump):
    if destination.resolve().is_relative_to(Path.cwd()):
        raise ValueError("Use a fresh directory outside the repository")
    if destination.exists():
        raise ValueError("Destination already exists")
    env = native_env(target, objdump)
    triple = {"windows": "x86_64-pc-windows-gnu", "linux": "x86_64-unknown-linux-gnu"}[target]
    name = "rlxmusic.exe" if target == "windows" else "rlxmusic"
    cmd = ["cargo", "build", "--offline", "--locked", "--release", "-p", "rlxmusic",
           "--target", triple, "--message-format=json-render-diagnostics"]
    if target == "windows":
        cmd += ["--config", ".cargo/config-windows.toml"]
    messages = [json.loads(line) for line in subprocess.check_output(cmd, encoding="utf-8", env=env).splitlines()]
    binary, = [Path(msg["executable"]) for msg in messages if msg.get("executable")
               and msg["target"]["name"] == "rlxmusic" and "bin" in msg["target"]["kind"]]
    data = binary.read_bytes()
    if not data.startswith(b"MZ" if target == "windows" else b"\x7fELF"):
        raise ValueError("Wrong executable format")
    # These fixed API routes contain directory-like fragments.
    scan = data.replace(b"/rank/home/", b"\0").replace(b"https://bd-api.kuwo.cn/api/ucenter/users/pub/", b"\0")
    if re.search(rb"(?i)(?:[a-z]:[\\/]users[\\/]|/(?:home|users)/|/private/var/folders/)", scan):
        raise ValueError("Remap private paths before packaging")
    for term in os.environ.get("PRIVATE_TERMS", "").splitlines():
        if term.strip() and term.casefold().encode() in data.lower():
            raise ValueError("Private term in executable")
    imports = inspect_imports(target, subprocess.check_output([objdump, "-p", binary], encoding="utf-8", env=env))
    packages = json.loads(subprocess.check_output(["cargo", "metadata", "--offline", "--locked",
                                                  "--all-features", "--format-version", "1"]))["packages"]
    shaders = None
    if target == "windows":
        package, = [p for p in packages if p["name"] == "gpui_renderer_d3d11"]
        folder, = [Path(m["out_dir"]) for m in messages
                   if m["reason"] == "build-script-executed" and m["package_id"] == package["id"]]
        source = Path(package["manifest_path"]).parent / "src/shaders.hlsl"
        shaders = shader_evidence(folder, source.read_bytes(), data)
    keys = graph(triple)
    notices = build(triple, keys, inventory("docs/dependencies.tsv"),
                    inventory("docs/sources.tsv"), license_pool(packages))
    files = {"LICENSE": Path("LICENSE").read_bytes(), "NOTICE": Path("NOTICE").read_bytes(),
             "ThirdPartyNotices.zip": notices, name: data,
             "README.txt": usage()}
    version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    destination.mkdir(mode=0o700, exist_ok=False)
    archive = destination / f"RLxMusic-{version}-{target}-x86_64.zip"
    portable_zip(archive, files, name)
    sha = hashlib.sha256(archive.read_bytes()).hexdigest()
    (destination / "SHA256SUMS").write_text(f"{sha}  {archive.name}\n", encoding="ascii")
    report = dict(target=triple, archive=archive.name, sha256=sha, version=version,
                  mode="default", shaders=shaders, libraries=imports, package_count=len(keys), signature="unsigned",
                  files={key: hashlib.sha256(val).hexdigest() for key, val in files.items()})
    (destination / "audit.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print("Local ZIP verified. Runtime and launch tests pending.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("target", choices=["windows", "linux"])
    parser.add_argument("destination", type=Path)
    parser.add_argument("--objdump", default="objdump")
    args = parser.parse_args()
    stage(args.target, args.destination, args.objdump)
