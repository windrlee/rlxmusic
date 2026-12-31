"""Verify source provenance for the candidate. This tool never downloads packages."""
import argparse
import csv
from pathlib import Path
import re
import tomllib

REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
GIT = re.compile(r"git\+(https://github.com/[\w.-]+/[\w.-]+)(?:\?[^#]+)?#([0-9a-f]{40})")
# Deliberately limited to the expressions reviewed for this lockfile.
SINGLE = {"MIT", "Apache-2.0", "MPL-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC",
          "Unicode-3.0", "CDLA-Permissive-2.0", "CC0-1.0", "Zlib"}
OPTIONS = SINGLE | {"GPL-2.0-only", "LGPL-2.1-or-later", "BSL-1.0", "Unlicense",
                    "0BSD", "MIT-0", "Apache-2.0 WITH LLVM-exception"}
COMBINED = {
    "(Apache-2.0 OR MIT) AND BSD-3-Clause": "Apache-2.0 AND BSD-3-Clause",
    "(MIT OR Apache-2.0) AND Unicode-3.0": "Apache-2.0 AND Unicode-3.0",
    "(MIT OR Apache-2.0) AND NCSA": "Apache-2.0 AND NCSA",
    "Apache-2.0 AND ISC": "Apache-2.0 AND ISC",
    "BSD-3-Clause AND MIT": "BSD-3-Clause AND MIT",
}


def route(expression):
    if expression in COMBINED:
        return COMBINED[expression]
    # Select the alternative actually shipped by these two archives.
    if expression == "BSD-3-Clause/MIT":
        return "BSD-3-Clause"
    if expression == "CC0-1.0 OR MIT-0 OR Apache-2.0":
        return "CC0-1.0"
    choices = set(re.split(r"\s+OR\s+|\s*/\s*", expression))
    if choices <= OPTIONS:
        for name in ("Apache-2.0", "MIT", "BSD-3-Clause"):
            if name in choices:
                return name
        if len(choices) == 1 and choices <= SINGLE:
            return expression
    raise SystemExit("Review new license expression: " + expression)


def provenance(item):
    source = item.get("source")
    if not source:
        return "workspace", "-"
    if source == REGISTRY and re.fullmatch("[0-9a-f]{64}", item.get("checksum", "")):
        name, version = item["name"], item["version"]
        return f"https://static.crates.io/crates/{name}/{name}-{version}.crate", item["checksum"]
    match = GIT.fullmatch(source)
    if match:
        url, commit = match.groups()
        return url.removesuffix(".git") + "/tree/" + commit, commit
    raise SystemExit("Unverified package origin: " + item["name"])


def manifest():
    lock = tomllib.loads(Path("Cargo.lock").read_text(encoding="utf-8"))["package"]
    lines = ["package\tversion\tlicense_route\tsource\tsha256_or_git_commit"]
    with open("docs/dependencies.tsv", encoding="utf-8") as stream:
        for item, row in zip(lock, csv.DictReader(stream, delimiter="\t"), strict=True):
            if (item["name"], item["version"]) != (row["package"], row["version"]):
                raise SystemExit("Dependency inventory out of sync")
            choice = route(row["declared_license"])
            evidence = row["license_text_evidence"]
            if not evidence or "REVIEW" in evidence or "reference-only:" in evidence:
                raise SystemExit("Missing evidence: " + item["name"])
            if evidence.startswith("attributed:") and evidence.split(":")[1] != choice:
                raise SystemExit("Conflicting attribution: " + item["name"])
            lines.append("\t".join([item["name"], item["version"], choice, *provenance(item)]))
    return ("\n".join(lines) + "\n").encode()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--write", action="store_true")
    destination = Path("docs/sources.tsv")
    expected = manifest()
    if parser.parse_args().write:
        destination.write_bytes(expected)
    elif destination.read_bytes() != expected:
        raise SystemExit("Source manifest changed. Review the lockfile and notices.")
    print(len(expected.splitlines()) - 1, "source records verified")
