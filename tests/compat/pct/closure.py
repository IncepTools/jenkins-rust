#!/usr/bin/env python3
"""Print the required-dependency closure of some plugins, read from a directory of .jpi/.hpi files.

Used by run-arm.sh to decide which plugins the test war bundles next to the jenkins-rust adapters
(tests/compat/README.md). Optional dependencies are not followed: the adapters work without them.

    closure.py <plugin-dir> <short-name>...
"""

import sys
import zipfile
from pathlib import Path


def manifest(path: Path) -> dict:
    """Return the main attributes of a plugin's MANIFEST.MF, with continuation lines joined."""
    with zipfile.ZipFile(path) as z:
        raw = z.read("META-INF/MANIFEST.MF").decode("utf-8").replace("\r", "")
    joined = raw.replace("\n ", "")
    out = {}
    for line in joined.split("\n"):
        if ": " in line:
            k, v = line.split(": ", 1)
            out[k] = v
    return out


def required_deps(attrs: dict) -> list:
    deps = []
    for entry in filter(None, attrs.get("Plugin-Dependencies", "").split(",")):
        if "resolution:=optional" in entry:
            continue
        deps.append(entry.split(":", 1)[0])
    return deps


def main() -> int:
    if len(sys.argv) < 3:
        print(__doc__, file=sys.stderr)
        return 2
    plugin_dir = Path(sys.argv[1])
    files = {p.stem: p for p in plugin_dir.iterdir() if p.suffix in (".jpi", ".hpi")}
    seen, todo = set(), list(sys.argv[2:])
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        if name not in files:
            print(f"missing plugin: {name}", file=sys.stderr)
            return 1
        seen.add(name)
        todo.extend(required_deps(manifest(files[name])))
    print("\n".join(sorted(seen)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
