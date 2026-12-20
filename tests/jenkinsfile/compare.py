#!/usr/bin/env python3
"""Compare jr-jenkinsfile with the controller's Declarative validator over a corpus.

Used by `make jenkinsfile-validate` (docs/components/jenkinsfile.md, "Correctness check").

1. Exports the step catalogue of the reference controller (compose profile `jenkinsfile`)
   with crates/jr-jenkinsfile/catalog/export-catalog.groovy, so both sides know the same
   plugins.
2. For every Jenkinsfile given (directories are searched for `*.Jenkinsfile` and `*.groovy`),
   asks the controller's `/pipeline-model-converter/validateJenkinsfile` (the JSON form of
   `/pipeline-model-converter/validate`, same validator) and runs
   `jr-jenkinsfile check --format json --catalog <export>`.
3. Prints every file whose verdict differs, then the counts. A file is **valid** for the
   controller when it answers `success`, and for jr-jenkinsfile when it reports no error.
   Files without a `pipeline` block are counted apart: the Declarative validator rejects them
   all ("did not contain the 'pipeline' step"), which says nothing about their syntax.

With --record FILE it writes each file's controller verdict and messages as JSON; the
crate's `tests/controller.rs` replays that record offline. Exit status: 0 when every
Declarative file agrees, 1 when any disagrees, 2 when the comparison could not run.

Only the standard library. The admin password is read from a file and never printed.
"""

from __future__ import annotations

import argparse
import base64
import http.cookiejar
import json
import re
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
EXPORT_SCRIPT = ROOT / "crates/jr-jenkinsfile/catalog/export-catalog.groovy"
REQUEST_TIMEOUT = 60
STARTUP_WAIT = 300  # seconds to wait for a controller that is still starting
NOT_DECLARATIVE = "did not contain the 'pipeline' step"
POSITION = re.compile(r"@ line (\d+), column (\d+)\.")


class Controller:
    """An authenticated session with a CSRF crumb."""

    def __init__(self, url: str, user: str, password: str) -> None:
        self.url = url.rstrip("/")
        token = base64.b64encode(f"{user}:{password}".encode()).decode()
        self.headers = {"Authorization": f"Basic {token}"}
        jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
        deadline = time.monotonic() + STARTUP_WAIT
        while True:
            try:
                crumb = json.loads(self.request("/crumbIssuer/api/json"))
                break
            except (urllib.error.URLError, ConnectionError) as e:
                # 503 while Jenkins starts, 401 until JCasC created the user, refused before.
                if time.monotonic() > deadline:
                    raise
                if isinstance(e, urllib.error.HTTPError) and e.code not in (401, 403, 503):
                    raise
                time.sleep(5)
        self.headers[crumb["crumbRequestField"]] = crumb["crumb"]

    def request(self, path: str, form: dict[str, str] | None = None) -> str:
        data = urllib.parse.urlencode(form).encode() if form is not None else None
        req = urllib.request.Request(self.url + path, data=data, headers=self.headers)
        with self.opener.open(req, timeout=REQUEST_TIMEOUT) as resp:
            return resp.read().decode("utf-8")

    def plugin_version(self, name: str) -> str:
        doc = json.loads(self.request("/pluginManager/api/json?depth=1&tree=plugins[shortName,version]"))
        for p in doc.get("plugins", []):
            if p.get("shortName") == name:
                return p.get("version", "")
        return ""

    def jenkins_version(self) -> str:
        req = urllib.request.Request(self.url + "/api/json?tree=mode", headers=self.headers)
        with self.opener.open(req, timeout=REQUEST_TIMEOUT) as resp:
            return resp.headers.get("X-Jenkins", "")

    def validate(self, text: str) -> tuple[bool, list[str]]:
        """(valid, messages) from the Declarative validator."""
        doc = json.loads(self.request("/pipeline-model-converter/validateJenkinsfile", {"jenkinsfile": text}))
        data = doc.get("data", {})
        messages: list[str] = []
        for entry in data.get("errors", []):
            err = entry.get("error", [])
            messages.extend([err] if isinstance(err, str) else err)
        return data.get("result") == "success", messages


def jenkinsfiles(paths: list[Path]) -> list[Path]:
    out: list[Path] = []
    for p in paths:
        if p.is_dir():
            out.extend(sorted(f for f in p.rglob("*") if f.suffix in (".Jenkinsfile", ".groovy") and f.is_file()))
        else:
            out.append(p)
    return out


def run_jr(jr: Path, catalog: Path, path: Path) -> dict:
    proc = subprocess.run(
        [str(jr), "check", "--format", "json", "--catalog", str(catalog), str(path)],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if proc.returncode not in (0, 1):
        raise RuntimeError(f"jr-jenkinsfile failed on {path}: {proc.stderr.strip()}")
    return json.loads(proc.stdout)["files"][0]


def short(message: str) -> str:
    """First line of a controller message, at most 160 characters."""
    first = message.strip().splitlines()[0] if message.strip() else ""
    return first if len(first) <= 160 else first[:157] + "..."


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("paths", nargs="+", type=Path, help="Jenkinsfiles or directories")
    ap.add_argument("--url", default="http://127.0.0.1:18082")
    ap.add_argument("--user", default="admin")
    ap.add_argument("--password-file", type=Path, default=ROOT / ".env.jenkins-admin-password")
    ap.add_argument("--jr", type=Path, default=ROOT / "target/debug/jr-jenkinsfile")
    ap.add_argument("--out", type=Path, default=ROOT / "target/jenkinsfile-compare",
                    help="where the exported catalogue and the JSON report go")
    ap.add_argument("--record", type=Path, help="write the controller verdicts here, for tests/controller.rs")
    ap.add_argument("--relative-to", type=Path, help="record paths relative to this directory")
    args = ap.parse_args()

    try:
        password = args.password_file.read_text(encoding="utf-8").strip()
        ctl = Controller(args.url, args.user, password)
        del password
        args.out.mkdir(parents=True, exist_ok=True)
        catalog = args.out / "catalog.json"
        exported = ctl.request("/scriptText", {"script": EXPORT_SCRIPT.read_text(encoding="utf-8")})
        json.loads(exported)  # a Groovy error comes back as text, not JSON
        catalog.write_text(exported, encoding="utf-8")
        versions = {
            "jenkins": ctl.jenkins_version(),
            "pipeline-model-definition": ctl.plugin_version("pipeline-model-definition"),
        }
    except (OSError, urllib.error.URLError, ValueError, KeyError) as e:
        print(f"compare: cannot reach the validator at {args.url}: {e}", file=sys.stderr)
        return 2

    files = jenkinsfiles(args.paths)
    rows = []
    for path in files:
        text = path.read_text(encoding="utf-8", errors="replace")
        crashed = False
        try:
            try:
                ok, messages = ctl.validate(text)
            except urllib.error.HTTPError as e:
                if e.code < 500:
                    raise
                # The validator itself failed (an exception in the plugin): no verdict.
                ok, messages, crashed = False, [f"HTTP {e.code} from the validator"], True
            jr = run_jr(args.jr, catalog, path)
        except (OSError, urllib.error.URLError, RuntimeError, ValueError) as e:
            print(f"compare: {path}: {e}", file=sys.stderr)
            return 2
        errors = [d for d in jr["diagnostics"] if d["severity"] == "error"]
        jr_ok = not errors and jr.get("omitted", 0) == 0
        scripted = any(NOT_DECLARATIVE in m for m in messages)
        name = str(path.relative_to(args.relative_to)) if args.relative_to else str(path)
        ctl_lines = sorted({int(m.group(1)) for msg in messages if (m := POSITION.search(msg))})
        jr_lines = sorted({d["start"]["line"] for d in errors})
        rows.append({
            "path": name,
            "controller_valid": ok,
            "controller_messages": [] if scripted else [short(m) for m in messages],
            "controller_lines": ctl_lines,
            "jr_valid": jr_ok,
            "jr_kind": jr["kind"],
            "jr_errors": [f'{d["start"]["line"]}:{d["start"]["column"]} {d["code"]}' for d in errors],
            "not_declarative": scripted,
            "controller_error": crashed,
        })

    crashed = [r for r in rows if r["controller_error"]]
    declarative = [r for r in rows if not r["not_declarative"] and not r["controller_error"]]
    agree = [r for r in declarative if r["controller_valid"] == r["jr_valid"]]
    stricter = [r for r in declarative if r["controller_valid"] and not r["jr_valid"]]
    looser = [r for r in declarative if not r["controller_valid"] and r["jr_valid"]]
    both_invalid = [r for r in agree if not r["controller_valid"]]
    # Same lines: every line the controller reports has a jr error (the controller stops at 10).
    same_lines = [r for r in both_invalid
                  if r["controller_lines"]
                  and set(r["controller_lines"]) <= {int(e.split(":")[0]) for e in r["jr_errors"]}]
    scripted = [r for r in rows if r["not_declarative"]]

    for label, group in (("jr-jenkinsfile stricter (controller: valid)", stricter),
                         ("jr-jenkinsfile looser (controller: invalid)", looser)):
        for r in group:
            print(f"{label}: {r['path']}")
            for m in r["controller_messages"]:
                print(f"    controller: {m}")
            for e in r["jr_errors"]:
                print(f"    jr:         {e}")
    print(f"controller: Jenkins {versions['jenkins']}, pipeline-model-definition {versions['pipeline-model-definition']}")
    print(f"files: {len(rows)}; Declarative: {len(declarative)}; without a pipeline block: {len(scripted)}")
    print(f"agree: {len(agree)}/{len(declarative)} "
          f"(both valid {len(agree) - len(both_invalid)}, both invalid {len(both_invalid)}, "
          f"of which every controller error line also has a jr error: {len(same_lines)})")
    print(f"disagree: {len(stricter) + len(looser)} (jr stricter {len(stricter)}, jr looser {len(looser)})")
    print(f"without a pipeline block, jr reports an error in {sum(1 for r in scripted if not r['jr_valid'])}")
    for r in crashed:
        print(f"controller failed (no verdict; jr {'valid' if r['jr_valid'] else 'invalid'}): {r['path']}")

    report = {"versions": versions, "rows": rows}
    (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if args.record:
        record = {
            "comment": "Written by tests/jenkinsfile/compare.py --record; replayed by tests/controller.rs.",
            "controller": versions,
            "cases": {r["path"]: {"valid": r["controller_valid"], "not_declarative": r["not_declarative"],
                                  "controller_error": r["controller_error"],
                                  "messages": r["controller_messages"]} for r in rows},
        }
        args.record.write_text(json.dumps(record, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0 if not stricter and not looser else 1


if __name__ == "__main__":
    sys.exit(main())
