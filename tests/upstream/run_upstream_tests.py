#!/usr/bin/env python3
"""Check and run the upstream Jenkins tests listed in manifest.toml.

Usage:
  python3 tests/upstream/run_upstream_tests.py --check                 # verify every listed test exists in jenkins/
  python3 tests/upstream/run_upstream_tests.py --list                  # print components and tests
  python3 tests/upstream/run_upstream_tests.py --component jr-logd     # print the Maven command (dry run)
  python3 tests/upstream/run_upstream_tests.py --component jr-logd --run   # run it (needs JDK 21+, Maven)

Running happens inside the jenkins/ submodule and only builds and tests stock Jenkins. Once an
adapter plugin exists, the same command will be extended to install it into the test harness.
Requires Python 3.11+ (tomllib) and no third-party packages.
"""
from __future__ import annotations

import argparse
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = Path(__file__).resolve().parent / "manifest.toml"
UPSTREAM = ROOT / "jenkins"


def load() -> dict:
    with MANIFEST.open("rb") as f:
        return tomllib.load(f)


def source_path(module: str, cls: str) -> Path:
    return UPSTREAM / module / "src" / "test" / "java" / (cls.replace(".", "/") + ".java")


def check(data: dict) -> int:
    if not (UPSTREAM / "pom.xml").exists():
        print("jenkins/ submodule is not checked out. Run: git submodule update --init --depth 1 jenkins")
        return 2
    head = subprocess.run(["git", "-C", str(UPSTREAM), "rev-parse", "HEAD"],
                          capture_output=True, text=True).stdout.strip()
    pinned = data["meta"]["pinned_upstream_commit"]
    problems = 0
    if head != pinned:
        print(f"WARNING: submodule is at {head}, manifest pins {pinned}. Update [meta] after re-checking tests.")
    for comp in data["component"]:
        for t in comp["tests"]:
            p = source_path(t["module"], t["class"])
            if not p.exists():
                print(f"MISSING [{comp['name']}] {t['module']}: {t['class']} ({p.relative_to(ROOT)})")
                problems += 1
    total = sum(len(c["tests"]) for c in data["component"])
    print(f"{total - problems}/{total} upstream tests found.")
    return 1 if problems else 0


def maven_commands(comp: dict) -> list[list[str]]:
    by_module: dict[str, list[str]] = {}
    for t in comp["tests"]:
        by_module.setdefault(t["module"], []).append(t["class"].rsplit(".", 1)[1])
    cmds = []
    for module, classes in sorted(by_module.items()):
        cmds.append([
            "mvn", "-B", "-pl", module, "-am",
            f"-Dtest={','.join(sorted(set(classes)))}",
            "-Dsurefire.failIfNoSpecifiedTests=false",
            "-Dspotbugs.skip", "-Dcheckstyle.skip", "-Dspotless.check.skip",
            "verify",
        ])
    return cmds


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--component")
    ap.add_argument("--run", action="store_true", help="actually run Maven (default: print the command)")
    args = ap.parse_args()
    data = load()

    if args.check:
        return check(data)
    if args.list:
        for c in data["component"]:
            print(f"{c['name']}: {c['why']}")
            for t in c["tests"]:
                print(f"  {t['module']:4} {t['class']}")
            for e in c.get("external", []):
                print(f"  ext  {e}")
        return 0
    if args.component:
        comp = next((c for c in data["component"] if c["name"] == args.component), None)
        if comp is None:
            print(f"Unknown component {args.component!r}")
            return 2
        rc = 0
        for cmd in maven_commands(comp):
            print("(cd jenkins &&", " ".join(cmd) + ")")
            if args.run:
                rc = subprocess.run(cmd, cwd=UPSTREAM).returncode or rc
        return rc
    ap.print_help()
    return 0


if __name__ == "__main__":
    sys.exit(main())
