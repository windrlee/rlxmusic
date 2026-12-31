"""Collect original license files for each desktop build graph. Never publishes."""
import argparse
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED
from desktop_deps import graph, TARGETS, MODES


def inventory(filename):
    with open(filename, encoding="utf-8", newline="") as stream:
        return {(row["package"], row["version"]): row for row in csv.DictReader(stream, delimiter="\t")}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def license_pool(packages):
    paths = [Path("LICENSE"), *sorted(Path("licenses/upstream").glob("*.txt"))]
    for pkg in packages:
        root = Path(pkg["manifest_path"]).parent
        paths.extend(p for p in root.iterdir() if p.name.upper().startswith(("LICENSE", "COPYING", "LICENCE", "NOTICE")))
        if pkg.get("license_file"):
            paths.append(Path(pkg["license_file"]))
    pool = {}
    for path in paths:
        if path.is_file():
            data = path.read_bytes()
            pool[digest(data)] = data
    return pool


def required(row):
    for entry in row["license_text_evidence"].split(","):
        fields = entry.split(":")
        if fields[0] == "attributed":
            yield fields[2]
        else:
            yield fields[-1]


def mpl_sources(keys, sources, cache):
    result = {}
    for key in sorted(keys):
        row = sources[key]
        if "MPL-2.0" not in row["license_route"]:
            continue
        filename = "-".join(key) + ".crate"
        if (Path(filename).name != filename or "\\" in filename
                or row["source"] != f"https://static.crates.io/crates/{key[0]}/{filename}"):
            raise ValueError("Unexpected MPL source path")
        for index in cache.iterdir():
            path = index / filename
            if path.is_file():
                data = path.read_bytes()
                if digest(data) == row["sha256_or_git_commit"]:
                    result["mpl/" + filename] = data
                    break
        else:
            raise ValueError("Missing or mismatched MPL source: " + filename)
    return result


def usage():
    return """RLxMusic Community · 本地测试版
免责声明与已知风险
本软件免费，供非商业学习研究使用。请遵守适用协议和法律，尊重版权。
未提供歌曲或音源脚本。五个平台在线播放需自行导入有权使用的脚本。
未导入脚本时搜索、封面等功能仍可能联网。脚本可以联网，请仅使用可信来源。
KW、KG、TX、WY、MG 的服务条款可能限制客户端接入、缓存和再分发。
如构建启用了 B 站完整服务，该服务可单独下载音频，请仅处理有权使用的内容。
KW、KG、TX 涉及第三方软件分发与接口使用限制，未确认取得专项授权。
请在使用或再分发前核对 https://www.tencentmusic.com/zh-cn/protocol.html 及适用的单独协议。
本项目与各平台无隶属或背书关系。代码许可不授予媒体或接口使用权。
上游补充说明涉及 24 小时清理要求。缓存清理不覆盖用户下载和全部本地数据。
详见 ThirdPartyNotices.zip 内的 LICENSE、NOTICE、licenses 和 README.txt。
本测试版没有开发者身份签名或公证。请勿关闭系统安全保护。
""".encode("utf-8")


def build(target, keys, evidence, sources, pool):
    out = io.BytesIO()
    mapping = ["package\tversion\tlicense_route\tsource\tsha256_or_git_commit\tlicense_files"]
    cache = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo") / "registry/cache"
    files = mpl_sources(keys, sources, cache)
    files["使用说明.txt"] = usage()
    files["README.txt"] = (
        "MPL-2.0 source code is included in mpl/ as original gzip-compressed tar archives (.crate).\n"
        "See docs/sources.tsv for versions, URLs, SHA-256 checksums and license files.\n"
        "The corresponding source is available under MPL-2.0. Application terms do not limit these rights.\n"
        "The inventory includes build dependencies. See LICENSE, NOTICE and licenses/ for details.\n"
    ).encode()
    for key in sorted(keys):
        item = sources[key]
        paths = []
        for sha in required(evidence[key]):
            if sha not in pool or digest(pool[sha]) != sha:
                raise SystemExit("Missing license text: " + " ".join(key))
            name = "texts/" + sha + ".txt"
            files[name] = pool[sha]
            paths.append(name)
        mapping.append("\t".join([*key, item["license_route"], item["source"], item["sha256_or_git_commit"], ",".join(paths)]))
    files["docs/sources.tsv"] = ("\n".join(mapping) + "\n").encode()
    for path in [Path("LICENSE"), Path("NOTICE"), *Path("licenses").rglob("*.txt")]:
        files[path.as_posix()] = path.read_bytes()
    with ZipFile(out, "w", ZIP_DEFLATED) as archive:
        for path, data in sorted(files.items()):
            archive.writestr(ZipInfo(path), data, compress_type=ZIP_DEFLATED)
    with ZipFile(out) as archive:
        if archive.testzip() is not None or any(archive.read(path) != data for path, data in files.items()):
            raise SystemExit("Notice archive validation failed: " + target)
    print(target, len(keys), "packages,", len(files), "files verified")
    return out.getvalue()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, help="New local directory. Omit to verify in memory.")
    parser.add_argument("--all-modes", action="store_true", help="Include optional service builds")
    args = parser.parse_args()
    destination = args.out
    if destination:
        destination.mkdir(exist_ok=False)
    packages = json.loads(subprocess.check_output(["cargo", "metadata", "--offline", "--locked",
                                                "--all-features", "--format-version", "1"]))["packages"]
    pool = license_pool(packages)
    evidence = inventory("docs/dependencies.tsv")
    sources = inventory("docs/sources.tsv")
    for target in TARGETS:
        for mode in MODES if args.all_modes else ("default",):
            label = target if mode == "default" else target + "-" + mode
            data = build(label, graph(target, mode), evidence, sources, pool)
            if destination:
                (destination / (label + ".zip")).write_bytes(data)
