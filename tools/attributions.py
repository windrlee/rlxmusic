"""Generate the supplemental attribution file from locked Cargo source distributions."""
import hashlib
import re
from pathlib import Path


def clean_name(s):
    return re.sub(r"<[^>]*>", "", s).strip()


def credit(package, locked, choice, filename):
    name, version = package["name"], package["version"]
    root = Path(package["manifest_path"]).parent
    authors = [clean_name(a) for a in package["authors"]]
    notices = set()
    if name == "r-efi":
        # Both releases ship copyright and authors in AUTHORS rather than Cargo.toml.
        text = (root / "AUTHORS").read_text(encoding="utf-8")
        copyright_lines, author_lines = text.split("COPYRIGHT: (ordered alphabetically)")[1].split("AUTHORS: (ordered alphabetically)")
        notices.update(line.strip() for line in copyright_lines.splitlines() if line.strip())
        authors = [clean_name(line) for line in author_lines.splitlines() if line.strip()]
    else:
        for path in root.rglob("*.rs"):
            for line in path.read_text(encoding="utf-8", errors="replace").splitlines()[:25]:
                line = line.strip().removeprefix("//").strip()
                if re.match(r"Copyright (?:©|\(c\)|[12])", line, re.I):
                    notices.add(line)
    if not authors or not all(authors) or not locked.get("checksum"):
        raise SystemExit(f"Missing attribution evidence for {name} {version}")
    lines = [f"{name} {version}", "Authors listed by upstream: " + ", ".join(authors),
             *sorted(notices), "Upstream: " + package["repository"],
             f"Source archive: https://static.crates.io/crates/{name}/{name}-{version}.crate",
             "Archive SHA-256: " + locked["checksum"],
             "Declared license: " + package["license"], f"Selected license: {choice} ({filename})"]
    if choice == "MPL-2.0":
        lines.append("The unmodified Source Code Form is available from the source archive above under MPL 2.0.")
    return "\n".join(lines)


def document(sections):
    header = ("RLxMusic supplemental third-party notices\n\n"
              "These packages use the license texts listed below. Author credits come from\n"
              "Cargo manifests or AUTHORS. Copyright lines are preserved where supplied.\n"
              "Contact addresses are omitted. This supplement accompanies NOTICE.\n")
    return (header + "\n" + "\n\n".join(sections[key] for key in sorted(sections)) + "\n").encode()


def fingerprint(section):
    return hashlib.sha256(section.encode()).hexdigest()
