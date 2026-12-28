#!/usr/bin/env python3
"""Writes THIRD_PARTY_NOTICES.md from the crates in Cargo.lock.

It covers the crates compiled into the release binaries: the normal (not dev or
build) dependencies of every release target. Licence texts are read from the
crate sources that `cargo metadata` points at.

Usage:
    python3 scripts/third-party-notices.py          # rewrite the file
    python3 scripts/third-party-notices.py --check  # fail if it is out of date
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT = ROOT / "THIRD_PARTY_NOTICES.md"

# Keep in step with .github/workflows/release.yml.
TARGETS = [
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
]

LICENSE_FILE = re.compile(
    r"(?i)^(licen[cs]e|copying|copyright|notice|unlicense)([-_.].*)?$"
)
# Files of the licences not chosen when a crate also offers MIT.
ALTERNATIVE_TO_MIT = re.compile(r"(?i)apache|zlib|boost|bsl|0bsd|unlicense|copying|cc0")

MIT_TERMS = """\
Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""


def metadata(target):
    command = [
        os.environ.get("CARGO", "cargo"),
        "metadata",
        "--format-version=1",
        "--locked",
        f"--filter-platform={target}",
    ]
    return json.loads(subprocess.check_output(command, cwd=ROOT))


def shipped_packages():
    """The packages linked into at least one release binary."""
    found = {}
    for target in TARGETS:
        data = metadata(target)
        packages = {package["id"]: package for package in data["packages"]}
        nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
        root = data["resolve"]["root"]
        seen, queue = set(), [root]
        while queue:
            current = queue.pop()
            if current in seen:
                continue
            seen.add(current)
            queue.extend(
                dependency["pkg"]
                for dependency in nodes[current]["deps"]
                if any(kind["kind"] is None for kind in dependency["dep_kinds"])
            )
        found.update({key: packages[key] for key in seen if key != root})
    return sorted(found.values(), key=lambda p: (p["name"], p["version"]))


def license_files(package):
    """(path inside the crate, text) of every licence file that applies."""
    crate = Path(package["manifest_path"]).parent
    paths = sorted(
        path
        for path in crate.rglob("*")
        if path.is_file() and LICENSE_FILE.match(path.name)
    )
    if "MIT" in (package["license"] or ""):
        chosen = [p for p in paths if not ALTERNATIVE_TO_MIT.search(p.name)]
        if any(p.parent == crate for p in chosen):
            paths = chosen
    result = []
    for path in paths:
        text = path.read_text(encoding="utf-8", errors="replace")
        lines = [line.rstrip() for line in text.lstrip("\ufeff").splitlines()]
        result.append((path.relative_to(crate).as_posix(), "\n".join(lines).strip("\n")))
    return result


def has_own_license(files):
    """Whether a crate ships a licence for itself, not only for bundled data."""
    return any("/" not in path for path, _ in files)


def render():
    packages = shipped_packages()
    texts = {}  # whitespace-normalized text -> (text, [users])
    without_file = []
    rows = []
    for package in packages:
        label = f"{package['name']} {package['version']}"
        expression = package["license"] or f"see {package['license_file']}"
        source = package["repository"] or "crates.io"
        rows.append(f"| {package['name']} | {package['version']} | {expression} | {source} |")
        files = license_files(package)
        if not has_own_license(files):
            authors = ", ".join(a.split(" <")[0] for a in package["authors"])
            without_file.append((label, expression, authors))
        for path, text in files:
            key = " ".join(text.split())
            texts.setdefault(key, (text, []))[1].append(f"{label} (`{path}`)")

    out = [
        "# Third-Party Notices",
        "",
        "<!-- Generated by scripts/third-party-notices.py. Do not edit. -->",
        "",
        "The `repoquiver` binaries include the Rust crates below, among them the",
        "tree-sitter runtime and grammars. Where a crate offers a choice of licences",
        "that includes MIT, RepoQuiver uses it under the MIT licence.",
        "",
        "| Crate | Version | Licence | Source |",
        "|---|---|---|---|",
        *rows,
        "",
        "## Rust standard library and musl",
        "",
        "The binaries also include the Rust standard library, used under the MIT",
        "licence (<https://github.com/rust-lang/rust/blob/master/COPYRIGHT>). The Linux",
        "release binaries link musl libc statically, which is MIT-licensed:",
        "Copyright © 2005-2020 Rich Felker, et al. (<https://musl.libc.org/>).",
        "The MIT terms are printed at the end of this file.",
        "",
        "## Licence texts",
    ]
    for text, users in sorted(texts.values(), key=lambda item: item[1][0]):
        out += ["", f"### {users[0]}", ""]
        if len(users) > 1:
            out += ["Also applies to: " + ", ".join(users[1:]) + ".", ""]
        out += ["````text", text, "````"]

    out += [
        "",
        "## Crates that ship no licence file of their own",
        "",
        "| Crate | Declared licence | Authors in the crate manifest |",
        "|---|---|---|",
        *[f"| {label} | {expr} | {authors or '—'} |" for label, expr, authors in without_file],
        "",
        "## MIT terms",
        "",
        "Applies to the crates in the table above, the Rust standard library, and musl.",
        "",
        "````text",
        MIT_TERMS,
        "````",
        "",
    ]
    return "\n".join(out)


def main(arguments):
    if arguments not in ([], ["--check"]):
        print(__doc__, file=sys.stderr)
        return 2
    content = render()
    if not arguments:
        with OUTPUT.open("w", encoding="utf-8", newline="\n") as file:
            file.write(content)
        print(f"wrote {OUTPUT.name}")
        return 0
    if OUTPUT.read_text(encoding="utf-8") != content:
        print(
            f"{OUTPUT.name} is out of date: run python3 scripts/third-party-notices.py",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
