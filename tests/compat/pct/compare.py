#!/usr/bin/env python3
"""Compare PCT arms test by test (tests/compat/README.md).

    compare.py <results-dir> [--baseline base] [--json out.json]

Reads <results-dir>/<arm>/<plugin>/**/TEST-*.xml (surefire reports copied by run-arm.sh) and
prints, per plugin, the counts per arm and every test whose outcome differs from the baseline
arm: failed or errored only with the adapters, passed only with the adapters, or missing (ran in
one arm and not the other, for example after a crashed fork). Exit status 1 if any test fails
in an arm but passed in the baseline.
"""

import argparse
import json
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

ARMS = ["base", "off", "stage1", "stage2", "primary"]


def outcomes(plugin_dir: Path) -> dict:
    """Map 'Class#method' to pass, fail, error or skip for one arm of one plugin."""
    out = {}
    for f in sorted(plugin_dir.rglob("TEST-*.xml")):
        try:
            root = ET.parse(f).getroot()
        except ET.ParseError:
            continue
        for tc in root.iter("testcase"):
            key = f"{tc.get('classname')}#{tc.get('name')}"
            if tc.find("failure") is not None:
                st = "fail"
            elif tc.find("error") is not None:
                st = "error"
            elif tc.find("skipped") is not None:
                st = "skip"
            else:
                st = "pass"
            # A rerun of the same test (flaky reruns) keeps the worst outcome.
            if out.get(key) in ("fail", "error") and st == "pass":
                continue
            out[key] = st
    return out


def evidence(plugin_dir: Path) -> str:
    """Jenkins starts that loaded the adapters, were configured, and saw every service UP.

    Counted from the surefire *-output.txt files run-arm.sh copies: every JenkinsRule
    start runs tests/compat/pct/init.groovy, which logs one "JR-PCT stage=" line and, when it
    configures the adapters, one "JR-PCT configured" line with the health of each service.
    """
    starts = loaded = configured = all_up = 0
    for f in plugin_dir.rglob("*-output.txt"):
        for line in f.read_text(errors="replace").splitlines():
            if "JR-PCT stage=" in line:
                starts += 1
                if "jr-logd-adapter" in line and "inactive" not in line:
                    loaded += 1
            elif "JR-PCT configured" in line:
                configured += 1
                if line.count("UP (") == 4:
                    all_up += 1
    return f"{starts}/{loaded}/{configured}/{all_up}"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("results")
    ap.add_argument("--baseline", default="base")
    ap.add_argument("--json")
    a = ap.parse_args()
    root = Path(a.results)
    arms = [x for x in ARMS if (root / x).is_dir()]
    plugins = sorted({p.name for arm in arms for p in (root / arm).iterdir() if p.is_dir()})
    report, regressions = {}, 0
    print("| Plugin | " + " | ".join(f"{x} pass/fail/err/skip" for x in arms) + " |")
    print("|---|" + "---|" * len(arms))
    details = []
    for plugin in plugins:
        per_arm = {arm: outcomes(root / arm / plugin) for arm in arms}
        cells = []
        for arm in arms:
            o = per_arm[arm]
            if not o:
                cells.append("not run")
                continue
            c = {s: sum(1 for v in o.values() if v == s) for s in ("pass", "fail", "error", "skip")}
            cells.append(f"{c['pass']}/{c['fail']}/{c['error']}/{c['skip']}")
        print(f"| {plugin} | " + " | ".join(cells) + " |")
        base = per_arm.get(a.baseline, {})
        report[plugin] = {"arms": per_arm, "diffs": {}}
        for arm in arms:
            if arm == a.baseline or not per_arm[arm] or not base:
                continue
            o = per_arm[arm]
            diff = []
            for key in sorted(set(base) | set(o)):
                b, x = base.get(key, "missing"), o.get(key, "missing")
                if b == x or {b, x} <= {"fail", "error"}:
                    continue
                diff.append((key, b, x))
                if x in ("fail", "error") and b == "pass":
                    regressions += 1
            if diff:
                report[plugin]["diffs"][arm] = diff
                details.append((plugin, arm, diff))
    print()
    print("Jenkins starts / with adapters loaded / configured / all four services UP:")
    print()
    print("| Plugin | " + " | ".join(arms) + " |")
    print("|---|" + "---|" * len(arms))
    for plugin in plugins:
        print(f"| {plugin} | " + " | ".join(evidence(root / arm / plugin) for arm in arms) + " |")
    print()
    for plugin, arm, diff in details:
        print(f"### {plugin}: {a.baseline} vs {arm}")
        for key, b, x in diff:
            print(f"- `{key}`: {b} -> {x}")
        print()
    if a.json:
        Path(a.json).write_text(json.dumps(report, indent=1, sort_keys=True))
    return 1 if regressions else 0


if __name__ == "__main__":
    sys.exit(main())
