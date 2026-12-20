#!/usr/bin/env python3
"""Create the golden jobs on two controllers, run build 1 of each, and wait until it settled.

Used by `make equivalence` (tests/equivalence/README.md). For each controller:

1. wait until Jenkins answers an authenticated `/api/json` (JCasC applied);
2. for each job in tests/golden/jobs/jobs.toml: delete it if it exists (so the next build is
   build 1 again), then create it with POST /createItem and a config.xml that wraps the script;
3. trigger build 1 of each job, in the listed order, and wait for it to finish.

Both controllers run at the same time; on each, jobs run one after another (the fingerprint
consumer must run after the producer). Then, on the migrated controller only, it waits until the
adapters verified each build's copy (the marker files in the build directory, read with
`docker compose exec`), because jr-logd and jr-artifacts serve a build from Rust only after that.
A build that never verifies is reported and makes the run fail: the comparison would then test
the stock read path, not the migrated one.

Only the standard library. The admin password is read from a file and never printed.
"""

from __future__ import annotations

import argparse
import base64
import http.cookiejar
import json
import subprocess
import sys
import threading
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from xml.sax.saxutils import escape

HERE = Path(__file__).resolve().parent
JOBS_DIR = HERE / "jobs"
REQUEST_TIMEOUT = 30

CONFIG_XML = """<?xml version='1.1' encoding='UTF-8'?>
<flow-definition plugin="workflow-job">
  <description>Golden case {case} (tests/golden/jobs/{script}). Created by tests/golden/run_golden.py.</description>
  <keepDependencies>false</keepDependencies>
  <properties/>
  <definition class="org.jenkinsci.plugins.workflow.cps.CpsFlowDefinition" plugin="workflow-cps">
    <script>{body}</script>
    <sandbox>true</sandbox>
  </definition>
  <triggers/>
  <disabled>false</disabled>
</flow-definition>
"""


class Controller:
    """One Jenkins controller, with its own session cookie and CSRF crumb."""

    def __init__(self, label: str, url: str, user: str, password: str) -> None:
        self.label = label
        self.url = url.rstrip("/")
        auth = base64.b64encode(f"{user}:{password}".encode()).decode()
        self._auth = f"Basic {auth}"
        self._opener = urllib.request.build_opener(
            urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar())
        )
        self._crumb: tuple[str, str] | None = None

    def request(
        self,
        path: str,
        method: str = "GET",
        data: bytes | None = None,
        content_type: str | None = None,
    ) -> tuple[int, bytes]:
        req = urllib.request.Request(self.url + path, data=data, method=method)
        req.add_header("Authorization", self._auth)
        if content_type:
            req.add_header("Content-Type", content_type)
        if method == "POST":
            if self._crumb is None:
                self._crumb = self._fetch_crumb()
            if self._crumb[0]:
                req.add_header(*self._crumb)
        try:
            with self._opener.open(req, timeout=REQUEST_TIMEOUT) as resp:
                return resp.status, resp.read()
        except urllib.error.HTTPError as e:
            return e.code, e.read()

    def _fetch_crumb(self) -> tuple[str, str]:
        status, body = self.request("/crumbIssuer/api/json")
        if status == 404:
            return ("", "")
        if status != 200:
            raise RuntimeError(f"{self.label}: crumb request answered {status}")
        j = json.loads(body)
        return (j["crumbRequestField"], j["crumb"])

    def json(self, path: str) -> dict | None:
        status, body = self.request(path)
        return json.loads(body) if status == 200 else None


def log(msg: str) -> None:
    print(msg, flush=True)


def wait_ready(c: Controller, timeout: float) -> None:
    deadline = time.monotonic() + timeout
    while True:
        try:
            if c.json("/api/json?tree=mode") is not None:
                log(f"{c.label}: ready")
                return
        except (urllib.error.URLError, ConnectionError, TimeoutError, OSError):
            pass
        if time.monotonic() > deadline:
            raise RuntimeError(f"{c.label}: not ready after {timeout:.0f}s")
        time.sleep(2)


def load_jobs(only: set[str] | None) -> list[dict]:
    with open(JOBS_DIR / "jobs.toml", "rb") as f:
        jobs = tomllib.load(f)["job"]
    if only:
        jobs = [j for j in jobs if j["name"] in only or j["case"] in only]
    return jobs


def recreate(c: Controller, job: dict) -> None:
    name = job["name"]
    q = urllib.parse.quote(name)
    existing = c.json(f"/job/{q}/api/json?tree=builds[number]")
    if existing is not None:
        # Builds first, one by one: deleting a job removes its directory without telling
        # RunListener.onDeleted (core AbstractItem.performDelete), so jr-logd would keep the old
        # build 1 and refuse the new one ("log is closed"). Deleting each build tells the
        # adapters, which delete their copies.
        for b in existing.get("builds", []):
            status, _ = c.request(f"/job/{q}/{b['number']}/doDelete", method="POST")
            if status not in (200, 302):
                raise RuntimeError(f"{c.label}: deleting {name} #{b['number']} answered {status}")
        status, _ = c.request(f"/job/{q}/doDelete", method="POST")
        if status not in (200, 302):
            raise RuntimeError(f"{c.label}: deleting {name} answered {status}")
    script = (JOBS_DIR / job["script"]).read_text(encoding="utf-8")
    xml = CONFIG_XML.format(case=job["case"], script=job["script"], body=escape(script))
    status, body = c.request(
        f"/createItem?name={q}",
        method="POST",
        data=xml.encode("utf-8"),
        content_type="application/xml; charset=utf-8",
    )
    if status != 200:
        raise RuntimeError(f"{c.label}: creating {name} answered {status}: {body[:200]!r}")


def run_build(c: Controller, job: dict, timeout: float) -> str:
    q = urllib.parse.quote(job["name"])
    status, _ = c.request(f"/job/{q}/build?delay=0sec", method="POST")
    if status not in (200, 201):
        raise RuntimeError(f"{c.label}: triggering {job['name']} answered {status}")
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        b = c.json(f"/job/{q}/1/api/json?tree=building,result")
        if b is not None and not b.get("building") and b.get("result"):
            return b["result"]
        time.sleep(1)
    raise RuntimeError(f"{c.label}: {job['name']} #1 did not finish in {timeout:.0f}s")


def check_absent(c: Controller, job: dict) -> list[str]:
    absent = job.get("absent", [])
    if not absent:
        return []
    q = urllib.parse.quote(job["name"])
    status, body = c.request(f"/job/{q}/1/consoleText")
    if status != 200:
        return [f"{c.label}: {job['name']} #1 consoleText answered {status}"]
    return [
        f"{c.label}: {job['name']} #1 console contains a value that must be masked"
        for s in absent
        if s.encode() in body
    ]


def drive(c: Controller, jobs: list[dict], args, problems: list[str]) -> None:
    try:
        wait_ready(c, args.ready_timeout)
        for job in jobs:
            recreate(c, job)
        log(f"{c.label}: {len(jobs)} jobs created")
        if c.label == "migrated":
            wait_adapters_up(args.migrated_service, args.ready_timeout)
            # The adapters delete their copies of deleted builds in the background.
            time.sleep(args.delete_settle)
        for job in jobs:
            result = run_build(c, job, args.build_timeout)
            log(f"{c.label}: {job['name']} #1 {result}")
            if result != "SUCCESS":
                problems.append(f"{c.label}: {job['name']} #1 finished {result}")
            problems.extend(check_absent(c, job))
    except Exception as e:  # noqa: BLE001 - reported, and the run fails
        problems.append(f"{c.label}: {e}")


ADAPTERS = ("jr-logd", "jr-artifacts", "jr-fingerprints", "jr-events")


def wait_adapters_up(service: str, timeout: float) -> None:
    """Waits until each adapter's last health transition since the container started is UP.

    An adapter starts UNKNOWN and probes on a timer; a build that starts before the probe uses
    stock storage only (documented failure behaviour), which would leave nothing to compare.
    The transitions are read from the controller's log: they are not exposed over HTTP.
    """
    started = subprocess.run(
        ["docker", "compose", "ps", "-q", service], capture_output=True, text=True, check=True
    ).stdout.strip()
    since = subprocess.run(
        ["docker", "inspect", "-f", "{{.State.StartedAt}}", started],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()
    deadline = time.monotonic() + timeout
    while True:
        out = subprocess.run(
            ["docker", "compose", "logs", "--no-log-prefix", "--since", since, service],
            capture_output=True,
            text=True,
            check=False,
        ).stdout
        state = {}
        for line in out.splitlines():
            for a in ADAPTERS:
                marker = f"{a} health "
                if marker in line and " -> " in line:
                    state[a] = line.split(marker, 1)[1].split(" -> ", 1)[1].split()[0]
        down = [a for a in ADAPTERS if state.get(a) != "UP"]
        if not down:
            log("migrated: every adapter reports its service UP")
            return
        if time.monotonic() > deadline:
            raise RuntimeError(f"adapters not UP after {timeout:.0f}s: {', '.join(down)}")
        time.sleep(2)


def build_dir(job: dict) -> str:
    return f"/var/jenkins_home/jobs/{job['name']}/builds/1"


def migrated_settled(service: str, job: dict) -> str | None:
    """None when the migrated controller verified this build's copies, else what is missing."""
    d = build_dir(job)
    checks = [f'test -f "{d}/jr-logd-verified.properties" || echo "jr-logd copy not verified"']
    if job.get("archives"):
        checks.append(
            f'grep -q "VERIFIED" "{d}/jr-artifacts.properties" 2>/dev/null '
            '|| echo "jr-artifacts copy not verified"'
        )
    fp = job.get("fingerprint")
    if fp:
        # With jrFingerprintStorage selected core keeps no stock file: the record is in
        # jr-fingerprints.
        f = f"/var/jenkins_home/fingerprints/{fp[:2]}/{fp[2:4]}/{fp[4:]}.xml"
        checks.append(f'test ! -e "{f}" || echo "stock fingerprint file still present"')
    script = "; ".join(checks)
    out = subprocess.run(
        ["docker", "compose", "exec", "-T", service, "sh", "-c", script],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if out.returncode != 0 and not out.stdout.strip():
        return f"docker compose exec failed: {out.stderr.strip()[:200]}"
    missing = out.stdout.strip()
    return missing or None


def wait_migrated(service: str, jobs: list[dict], timeout: float) -> list[str]:
    deadline = time.monotonic() + timeout
    pending = {j["name"]: j for j in jobs}
    last: dict[str, str] = {}
    while pending:
        for name, job in list(pending.items()):
            missing = migrated_settled(service, job)
            if missing is None:
                log(f"migrated: {name} #1 verified by the adapters")
                del pending[name]
            else:
                last[name] = missing
        if not pending or time.monotonic() > deadline:
            break
        time.sleep(3)
    return [f"migrated: {n} #1: {last[n]}".replace("\n", "; ") for n in pending]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--stock", required=True, help="stock controller URL")
    p.add_argument("--migrated", required=True, help="migrated controller URL")
    p.add_argument("--user", default="admin")
    p.add_argument("--password-file", required=True, type=Path)
    p.add_argument(
        "--migrated-service",
        default="jenkins-migrated",
        help="compose service of the migrated controller, for the verification check",
    )
    p.add_argument("--only", action="append", help="job name or case id; repeatable")
    p.add_argument("--ready-timeout", type=float, default=300)
    p.add_argument("--build-timeout", type=float, default=600)
    p.add_argument("--verify-timeout", type=float, default=180)
    p.add_argument("--delete-settle", type=float, default=5)
    args = p.parse_args()

    password = args.password_file.read_text(encoding="utf-8")
    jobs = load_jobs(set(args.only) if args.only else None)
    if not jobs:
        log("no golden jobs selected")
        return 2
    sides = [
        Controller("stock", args.stock, args.user, password),
        Controller("migrated", args.migrated, args.user, password),
    ]
    problems: list[str] = []
    threads = [threading.Thread(target=drive, args=(c, jobs, args, problems)) for c in sides]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    if not problems:
        problems.extend(wait_migrated(args.migrated_service, jobs, args.verify_timeout))
    for msg in problems:
        log(f"PROBLEM {msg}")
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
