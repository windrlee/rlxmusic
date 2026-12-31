"""Inventory static HTTPS origins in adapter code, excluding test fixtures and comments."""
import argparse
import re
from pathlib import Path
from urllib.parse import urlsplit

IDENTIFIER = re.compile(r'"(?:userid|user_id|uid|uin|wid|guid|mid|dfid)"\s*[:,]\s*(?:"[a-zA-Z0-9_-]{6,}"|[1-9]\d{5,})', re.I)
MEMBER = re.compile(r'"vip"\s*:\s*"?[1-9]', re.I)
URL = re.compile(r'https?://[A-Za-z0-9.-]+(?::\d+)?', re.I)


def audit(code, filename):
    origins = set()
    for line in code.splitlines():
        if line.lstrip().startswith("//"):
            continue
        if IDENTIFIER.search(line) or MEMBER.search(line):
            raise SystemExit("Review fixed identity in " + filename)
        for match in URL.finditer(line):
            url = urlsplit(match[0])
            if url.scheme != "https":
                raise SystemExit("Plain HTTP origin in " + filename)
            origins.add(url.netloc)
    return origins


def manifest():
    rows = ["adapter\tfile\tstatic_https_origin"]
    for platform in ("kg", "kw", "mg", "tx", "wy"):
        for path in sorted(Path("crates/lx-" + platform, "src").rglob("*.rs")):
            code = path.read_text(encoding="utf-8")
            code = re.sub(r"(?ms)^#\[cfg\(test\)\]\s*mod tests\s*\{.*?^\}", "", code)
            for host in sorted(audit(code, path.name)):
                rows.append("\t".join([platform, path.name, host]))
    return ("\n".join(rows) + "\n").encode()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--write", action="store_true")
    path = Path("docs/platforms.tsv")
    expected = manifest()
    if parser.parse_args().write:
        path.write_bytes(expected)
    elif path.read_bytes().replace(b"\r\n", b"\n") != expected:
        raise SystemExit("Static origins changed. Review docs/platforms.tsv")
    print(len(expected.splitlines()) - 1, "adapter file and origin pairs verified")
