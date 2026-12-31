"""Only create drafts and add missing assets. Never publish, delete or replace."""
import hashlib
import json
import os
from pathlib import Path
import re
import sys
from urllib.request import Request, urlopen
from installers import TARGETS, filenames, version


def api(path, payload=None, upload=False):
    repo = os.environ["GITHUB_REPOSITORY"]
    host = "uploads.github.com" if upload else "api.github.com"
    headers = {"Authorization": "Bearer " + os.environ["GH_TOKEN"],
               "Accept": "application/vnd.github+json", "User-Agent": "RLxMusic-build"}
    data = None
    if payload is not None:
        headers["Content-Type"] = "application/octet-stream" if upload else "application/json"
        data = payload if upload else json.dumps(payload).encode()
    with urlopen(Request(f"https://{host}/repos/{repo}{path}", data=data, headers=headers),
                 timeout=180) as response:
        return json.load(response)


def check_draft(release, tag, commit):
    if (release.get("draft") is not True or release.get("tag_name") != tag
            or release.get("target_commitish") != commit):
        raise ValueError("Expected an unpublished draft for this exact commit")


def prepare(tag, commit):
    page = 1
    while True:
        releases = api(f"/releases?per_page=100&page={page}")
        for item in releases:
            if item["tag_name"] == tag:
                check_draft(item, tag, commit)
                return item["id"]
        if len(releases) < 100:
            break
        page += 1
    release = api("/releases", dict(tag_name=tag, target_commitish=commit, draft=True,
                  prerelease=False, name="RLxMusic Community " + tag,
                  body="待验收。仅在四平台任务完成且 SHA256SUMS 齐全后复核。请勿直接发布。\n\n"
                       "macOS 使用临时签名，未公证。Windows 和 Linux 安装包未签名。"
                       "免责声明：不附带歌曲或音源脚本，未导入音源也可能联网。请遵守适用协议。平台接入、缓存及分发限制为已知风险，未确认获得专项授权。详见安装包使用说明。"))
    check_draft(release, tag, commit)
    return release["id"]


def assets(route, tag, commit):
    release = api(route)
    check_draft(release, tag, commit)
    return {a["name"]: a for a in release["assets"]}


def add(route, tag, commit, name, data):
    digest = "sha256:" + hashlib.sha256(data).hexdigest()
    found = assets(route, tag, commit).get(name)
    if found is None:
        found = api(route + "/assets?name=" + name, data, upload=True)
    if (found["name"] != name or found.get("digest") != digest or found["state"] != "uploaded"
            or found["size"] != len(data)):
        raise ValueError("Asset incomplete or different. No overwrite: " + name)


def checksums(items, v):
    expected = {name for target in TARGETS for name in filenames(target, v)}
    if set(items) - {"SHA256SUMS"} != expected:
        raise ValueError("Unexpected or missing release files")
    lines = []
    for name in sorted(expected):
        meta = items[name]
        if (meta["state"] != "uploaded" or not meta["size"]
                or not re.fullmatch("sha256:[a-f0-9]{64}", meta.get("digest") or "")):
            raise ValueError("Missing asset integrity evidence")
        lines.append(meta["digest"][7:] + "  " + name + "\n")
    return "".join(lines).encode()


def main(args):
    action = args[0]
    if os.environ.get("GITHUB_ACTIONS") != "true":
        raise SystemExit("Only available inside the draft workflow")
    repo = api("")
    if repo["visibility"] != "public" or repo["fork"]:
        raise SystemExit("Public upstream only")
    v = version()
    tag = "v" + v
    commit = os.environ["GITHUB_SHA"]
    ref = os.environ["GITHUB_REF"]
    if action == "prepare":
        if ref not in ("refs/heads/" + repo["default_branch"], "refs/tags/" + tag):
            raise ValueError("Use the default branch or matching version tag")
        if api("/commits/" + repo["default_branch"])["sha"] != commit:
            raise ValueError("Build only the current default branch tip")
        for match in api("/git/matching-refs/tags/" + tag):
            if match["ref"] == "refs/tags/" + tag and api("/commits/" + tag)["sha"] != commit:
                raise ValueError("Existing tag points to a different commit")
        rid = prepare(tag, commit)
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as stream:
            print(f"rid={int(rid)}", file=stream)
        return
    route = "/releases/" + str(int(os.environ["DRAFT_ID"]))
    if action == "upload":
        target, folder = args[1], Path(args[2])
        archive, installer, audit = filenames(target, v)
        report = json.loads((folder / audit).read_text(encoding="utf-8"))
        if report["commit"] != commit or report["target"] != TARGETS[target] or report["version"] != v:
            raise ValueError("Wrong build provenance")
        for name, key in [(archive, "sha256"), (installer, "installer_sha256"), (audit, None)]:
            data = (folder / name).read_bytes()
            if key and hashlib.sha256(data).hexdigest() != report[key]:
                raise ValueError("Asset changed after packaging")
            add(route, tag, commit, name, data)
    elif action == "finish":
        add(route, tag, commit, "SHA256SUMS", checksums(assets(route, tag, commit), v))
    else:
        raise ValueError("Unknown action")


if __name__ == "__main__":
    main(sys.argv[1:])
