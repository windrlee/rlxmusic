"""Inspect Cargo normal and build edges, including build tools. Not a binary SBOM."""
import csv
import subprocess
from collections import Counter

TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-gnu")


MODES = ("default", "bili-metadata", "bili")


def check_graph(keys, mode):
    names = {name for name, _ in keys}
    if "rlxmusic" not in names or "libfuzzer-sys" in names:
        raise SystemExit("Unexpected desktop graph")
    if mode not in MODES or ("bili-dl" in names) != (mode != "default"):
        raise SystemExit("Unexpected optional dependency for " + mode)


def graph(target, mode="default"):
    features = [] if mode == "default" else ["--features", "lx-service/" + mode]
    text = subprocess.check_output([
        "cargo", "tree", "--offline", "--locked", "-p", "rlxmusic",
        *features, "--target", target, "--edges", "normal,build", "--prefix", "none", "--format", "{p}"
    ], encoding="utf-8")
    keys = set()
    for line in text.splitlines():
        name, version, *_ = line.split()
        if not version.startswith("v"):
            raise SystemExit("Unexpected Cargo tree entry")
        keys.add((name, version[1:]))
    check_graph(keys, mode)
    return keys


def verify():
    with open("docs/sources.tsv", encoding="utf-8") as stream:
        records = list(csv.DictReader(stream, delimiter="\t"))
    routes = {(r["package"], r["version"]): r["license_route"] for r in records}
    if len(records) != len(routes):
        raise SystemExit("Ambiguous package source")
    for target in TARGETS:
        keys = graph(target)
        if not keys <= routes.keys():
            raise SystemExit("Unreviewed dependency in " + target)
        counts = Counter(routes[k] for k in keys)
        print(target, len(keys), "normal/build packages,", counts["MPL-2.0"], "MPL-2.0")


if __name__ == "__main__":
    verify()
