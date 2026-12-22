# Stock vs migrated Jenkins: B1, B5, B6, B7, size S

This report answers question **C** from the [baseline](baseline-2.595.md): does the same Jenkins
behave better with the four Phase 1 Rust services behind it? It compares two controllers on the
same machine, serving the same builds, with the same Jenkins, plugins and JVM flags. The only
difference is that one controller has the four adapters installed and pointed at the services.

Question A (how stock Jenkins behaves) is answered in the baseline. Question B (how fast the
Rust services are when called directly) is answered in its
[section B](baseline-2.595.md#b-rust-services-called-directly). A fast RPC is not an end-to-end
gain: the adapter, the gRPC client and the controller's own work all sit between a user and the
service, and this report measures the whole path.

## Summary

| Question | Answer from this run |
|---|---|
| Is the migrated controller better overall? | **No, not at this commit.** It is the same on 6 of 9 page reads, worse on the three pages the services now serve (console HTML, console text, artifact download), better on webhook intake latency, and worse at startup and fingerprint cleanup |
| Where is it worse? | Artifact download p50 5.5× (11.1 → 61.5 ms), p99 7.2×. Console text p99 3.5× (19.0 → 65.5 ms). Console HTML p99 1.7× (69.7 → 118.3 ms). Fingerprint cleanup 3.1× (12.5 → 39.3 s). Startup +0.54 s (+5 %) |
| Where is it better? | Webhook intake: p50 2.74 → 2.00 ms, p99 5.18 → 3.51 ms. But the controller then took a further 629–761 s to work through the 24,000 events that stock handled within the 120 s storm |
| Did the data really live in the services? | Yes. Every measured artifact download, console text and console page read went to a service, with 0 fallbacks to stock (counters below). Fingerprints were moved out of the stock files entirely |
| Is this the current code? | No. The migrated side ran commit `3432f97` (2026-12-21). It predates `03690e1` and `fff4135`, the adapter startup health fix on `main` |

## Setup

Jenkins `2.595` (`jenkins/jenkins:2.595-jdk21`) · JDK `21.0.13.1` · heap `-Xms4g -Xmx4g` (G1) ·
`plugins.txt` `a370eed476fb58b92d743d486fb250b9a7f98616a530f3b108c7bc3aca32e703` · data size `S`,
generator seed `1`, `--log-shape ansi --artifacts 0` plus 400 real builds (below) · hardware:
24 vCPU QEMU VM, Intel Xeon Platinum 8168, 62 GiB RAM, NVMe-class virtual disk, the same machine
as the baseline. All four services and both controllers ran on that one machine, with every port
bound to `127.0.0.1`.

| Item | Stock side | Migrated side |
|---|---|---|
| Code | Jenkins and plugins only | jenkins-rust at **`3432f97`**: the four service images and the five adapter `.hpi` files (`jr-common` plus one per service) built from it |
| Plugins | The 105 from `plugins.txt`. The adapter plugins were moved out of the home | The same 105 plus the five adapter plugins |
| Adapter modes | — | `jr-logd` `PRIMARY`, `jr-artifacts` `PRIMARY`, `jr-fingerprints` `PRIMARY` with `JrFingerprintStorage` selected, `jr-events` `DELIVER`. Effective modes were read before and after every run and were `[PRIMARY, PRIMARY, PRIMARY, DELIVER]` each time |
| Auto-rollback | — | **Off** during measurement (`setAutoRollback(false)` on all four). [Why](#the-two-automatic-rollbacks) |
| Native event delivery | — | Not used: `NATIVE` mode needs a `NativeEventFactory`, and none is shipped. `DELIVER` forwards each event to the stock `github-webhook/` endpoint |
| Webhook target (B6) | `/github-webhook/` on the controller | `jr-events` intake `:7442/webhook/github`; the adapter re-posts to the controller's `github-webhook/` |
| Fingerprints | 10,800 stock XML files | 0 stock files; 10,800 records in `jr-fingerprints` |

### The builds both sides serve

The migrated controller started from a copy of the `ansi` home (200 jobs, 10,000 builds,
10,000 fingerprints). Through that controller, with the adapters active, 400 new builds ran on
10 agents at 2 builds/s: folder `cmp`, jobs `c-01`…`c-40`, 10 builds each. Each build writes a
1,600-line log and archives two 1 MiB random files with fingerprints. After the builds:

| Service | State after the builds |
|---|---|
| `jr-logd` | 395 of 400 logs written and verified (`matched=395`). The 5 others are build 1 of `c-01`…`c-05`, which started before the adapter saw the service healthy and stayed on stock. No page in this report reads build 1 |
| `jr-artifacts` | 400 builds `VERIFIED`, 800 files, 838,860,800 bytes copied |
| `jr-fingerprints` | All 10,800 records moved into the service (see the [startup sync finding](#other-findings)); 0 stock files left on the migrated side |

The stock home was copied from the migrated one before the fingerprints moved, and the adapter
plugins were then removed from the copy. Both sides therefore serve the same 400 builds: the
stock side from its files, the migrated side from the services.

### Method

- 5 rounds per scenario, alternating stock and migrated within each round.
- The controller restarts between sides and between rounds. B1 and B7 drop the page cache before
  each run.
- Load comes from `jr-bench-driver`, open loop. B5 sends 20 requests/s for 45 s per page type,
  with concurrency 32, after a 10 s warm-up per page type. The paths are builds 2–10 of the 40
  `cmp` jobs, and 200 fingerprints from those builds.
- Resources per run: controller cgroup CPU, the sum of the four services' cgroup CPU, controller
  `/proc/<pid>/io`, RSS, and G1 total GC time (`jstat -gcutil`, last column).
- **Verdict rule.** Each side has 5 per-run values. If the two min–max ranges overlap, the
  verdict is **same**. If the migrated range lies entirely below the stock range, it is
  **better**; entirely above, **worse**. Lower is better for every metric here. Tables give the
  median of the 5 values and the range.

## Results

### Per-scenario table

Latency in ms; rate in requests/s achieved. The ratio is migrated median / stock median.

| Scenario | Stock p50 | Stock p99 | Stock rate | Migrated p50 | Migrated p99 | Migrated rate | Ratio p50 / p99 | Verdict p50 / p99 |
|---|---|---|---|---|---|---|---|---|
| B5 JOB (job page) | 27.7 (26.6–29.3) | 33.3 (32.9–34.9) | 20.01 | 27.5 (26.5–30.0) | 33.6 (31.2–34.5) | 20.01 | 0.99 / 1.01 | same / same |
| B5 HIST (build history) | 15.6 (15.4–16.8) | 19.2 (18.6–20.4) | 20.02 | 15.8 (15.4–16.2) | 18.9 (18.0–20.8) | 20.01 | 1.02 / 0.99 | same / same |
| B5 APIJOB (job JSON) | 7.5 (7.0–7.8) | 10.1 (9.9–10.9) | 20.02 | 7.6 (6.9–7.9) | 10.2 (9.6–10.4) | 20.02 | 1.01 / 1.01 | same / same |
| B5 APIROOT (root JSON) | 10.0 (9.8–10.4) | 13.2 (12.9–13.6) | 20.02 | 10.0 (9.6–10.5) | 12.9 (12.5–13.9) | 20.02 | 1.00 / 0.97 | same / same |
| B5 CONSOLE (console HTML) | 63.2 (62.4–65.6) | 69.7 (69.0–78.3) | 19.99 | 69.1 (68.3–70.3) | 118.3 (118.1–119.9) | 19.99 | 1.09 / 1.70 | **worse / worse** |
| B5 CTEXT (console text) | 16.6 (16.1–17.0) | 19.0 (18.7–19.5) | 20.01 | 18.8 (18.1–19.0) | 65.5 (65.3–66.1) | 20.01 | 1.14 / 3.45 | **worse / worse** |
| B5 ARTLIST (artifact list) | 27.3 (26.7–28.1) | 30.6 (30.1–31.9) | 20.01 | 27.6 (27.3–29.8) | 31.9 (31.5–37.5) | 20.01 | 1.01 / 1.04 | same / same |
| B5 ARTGET (1 MiB artifact) | 11.1 (10.6–11.8) | 14.4 (13.8–15.1) | 20.02 | 61.5 (61.3–61.8) | 103.6 (79.8–104.8) | 19.99 | 5.51 / 7.20 | **worse / worse** |
| B5 FP (fingerprint JSON) | 6.9 (6.7–7.6) | 9.6 (9.3–10.1) | 20.02 | 7.1 (6.6–7.6) | 9.8 (9.3–10.2) | 20.02 | 1.02 / 1.02 | same / same |
| B6 webhook intake | 2.74 (2.30–2.89) | 5.18 (4.43–6.89) | 200.00 | 2.00 (1.72–2.25) | 3.51 (3.28–4.13) | 200.01 | 0.73 / 0.68 | **better / better** |
| B6 UI during the storm | 28.1 (27.8–29.3) | 37.7 (36.5–42.1) | 10 | 29.6 (28.9–30.1) | 39.5 (37.3–41.0) | 10 | 1.05 / 1.05 | same / same (not like for like, [see B6](#b6-webhook-storm)) |

Every B5 request returned 200 on both sides: 4,500 of 4,500 per page type per side, no
saturation skips. Every B6 webhook was accepted on both sides: 24,000 of 24,000 per run.

| Scenario | Stock | Migrated | Ratio | Verdict |
|---|---|---|---|---|
| B1 ready time (s) | 11.19 (10.97–11.40) | 11.73 (11.70–11.95) | 1.05 | **worse** |
| B7 fingerprint cleanup (s) | 12.48 (12.24–12.85) | 39.29 (38.78–40.19) | 3.15 | **worse** |
| B6 time until the controller has handled all 24,000 events (s) | ≤ 120 (handled during the storm) | 749–881 (120 + drain of 629–761) | ≈ 6.3 | **worse** |

### Proof that the services served the requests

Counters were read before and after each migrated B5 round, over the 9 measured page types
(9 × 900 requests). The numbers were identical in all 5 rounds:

| Counter | Delta per round | What it shows |
|---|---|---|
| `jr-artifacts` adapter `primaryReads` | +900 | All 900 ARTGET requests read from the service |
| `jr-artifacts` `Read` RPCs / bytes read | +900 / +943,718,400 | 900 × 1 MiB, exactly one file per request |
| `jr-artifacts` `List` + `Stat` RPCs | +1,800 / +1,800 | ARTLIST pages listed the service, 2 of each per page |
| `jr-artifacts` adapter `readFallbacks`, `stockFallbacks` | +0, +0 | No read went back to stock files |
| `jr-logd` `Read` / `Stat` RPCs | +1,800 / +2,700 | CTEXT: 1 Read + 1 Stat each (900 + 900). CONSOLE: 1 Read + 2 Stat each (900 + 1,800) |
| `jr-logd` adapter `readFallbacks`, `stockFallbacks` | +0, +0 | No log read fell back |
| Effective modes, before and after | `[PRIMARY, PRIMARY, PRIMARY, DELIVER]` | No rollback during any measured run |
| `jr-fingerprints` `Load` RPCs | +0 | See below |

Before measuring, three direct proofs were taken (raw files `cmp-proof-artifacts.txt` and
`cmp-proof-logs-events.txt`):

- **Artifacts.** With the stock `a-1.bin` of a build moved away, the download still returned 200
  with the same SHA-256, and the listing was complete. `primaryReads` went up by 2.
- **Logs.** 9 `consoleText` requests added 9 `Read` and 9 `Stat` calls on `jr-logd`. 3 HTML
  console requests added 3 `Read` and 6 `Stat`. `readFallbacks` stayed 0. Hiding the stock log
  is **not** a valid proof for logs. The adapter compares the stock log length with its marker
  and serves stock when they differ, so a hidden stock log gives an empty response by design.
- **Events.** 10 webhooks sent to `jr-events` gave 10 received, 10 acknowledged, 10 forwarded and
  0 rejected.

**Fingerprints.** The migrated home has no stock fingerprint files, so every fingerprint Jenkins
reads must come from the service. The B5 FP rows, however, did not call the service during
measurement: `Load` did not increase. The controller keeps loaded fingerprints in memory, and the
10 s warm-up had already loaded all 200. So the FP row compares two in-memory caches, and
"same" is expected. B7 does read every record from the service.

### B1: cold start

`ready_s` runs from container start until the first authenticated API call returns 200, with
page cache dropped. The migrated controller is **0.54 s slower (+5 %)**. Its range,
11.70–11.95 s, lies entirely above stock's 10.97–11.40 s. It loads five more plugins and
configures four adapters (gRPC channels, health probes, the fingerprint storage) during startup.
The startup itself was not profiled, so how the 0.54 s splits among these is not measured.

### B5: page reads

**Six page types are the same, as they should be.** JOB, HIST, APIJOB and APIROOT render from
`build.xml` and job configuration, which no Phase 1 service owns. ARTLIST does call the service
(2 `List` + 2 `Stat` per page), but the list is small and the page cost is Jelly rendering. FP is
answered from the controller's in-memory cache (above).

**Three page types are worse, and they are exactly the three that read data from a service:**

| Page | p50 change | p99 change | Controller CPU per 45 s run | Service CPU per 45 s run |
|---|---|---|---|---|
| ARTGET | +50.4 ms (5.5×) | +89.2 ms (7.2×) | 7.4 → 11.5 s | 0.02 → 12.41 s |
| CTEXT | +2.2 ms (1.14×) | +46.5 ms (3.45×) | 13.3 → 16.9 s | 0.02 → 2.16 s |
| CONSOLE | +5.9 ms (1.09×) | +48.6 ms (1.70×) | 59.6 → 65.4 s | 0.02 → 2.10 s |

What is measured and what is not:

- **ARTGET.** The service spent 12.41 s of CPU on 900 reads of 1 MiB: about 13.8 ms of CPU per
  MiB served. The `jr-artifacts` read path verifies the SHA-256 of every stored chunk on read
  (`store.rs`, `read_chunk`). That is one known cost. It was not profiled, so how much of the
  13.8 ms it accounts for is not measured. The controller also spent about 4.6 ms more CPU per
  request than stock. Stock serves the file from the page cache in 11 ms.
- **CTEXT and CONSOLE.** The service-side read is fast: `jr-logd`'s own histogram gives a mean
  of 0.88 ms per `Read` (4.21 s over 4,808 reads, cumulative). The p50 moves by only 2–6 ms. The
  p99 moves by 46–49 ms, and it does so in every run (CTEXT p99 range 65.3–66.1 ms). A tail that
  is that constant points to a fixed delay rather than load.
- **Lead, not a finding.** All three worse pages gain a p99 step of roughly 40–90 ms. That is
  the size of the Linux delayed-ACK timer (40 ms) interacting with small writes on a streaming
  connection. This is a hypothesis to check first; it was not tested.

Resource use per page type (median of 5, over each 45 s run):

| Page | Controller CPU s, stock → migrated | GC s, stock → migrated | RSS after, MB, stock → migrated |
|---|---|---|---|
| JOB | 28.3 → 28.8 | 0.013 → 0.031 | 3,328 → 4,295 |
| HIST | 14.0 → 14.7 | 0.013 → 0.036 | 3,331 → 4,289 |
| APIJOB | 4.8 → 4.8 | 0 → 0 | 3,334 → 4,291 |
| APIROOT | 7.8 → 8.6 | 0 → 0 | 3,335 → 4,291 |
| CONSOLE | 59.6 → 65.4 | 0.062 → 0.060 | 3,355 → 4,337 |
| CTEXT | 13.3 → 16.9 | 0 → 0 | 3,362 → 4,356 |
| ARTLIST | 24.9 → 25.5 | 0.021 → 0.024 | 3,379 → 4,382 |
| ARTGET | 7.4 → 11.5 | 0 → 0.071 | 3,383 → 4,416 |
| FP | 3.0 → 3.2 | 0 → 0 | 3,384 → 4,416 |

GC time is negligible on both sides: under 0.1 s per 45 s run, with no full collections.
Controller disk writes were 3.7 MB per run on both sides, and block reads were 0 on both sides
(everything came from the page cache). The migrated controller's RSS is about 1 GB higher. With
`-Xms4g`, RSS shows how much of the heap the JVM has touched, not the live set. A higher RSS
here means more allocation between collections, which agrees with the extra CPU. The heap live
set was not measured in this comparison.

### B6: webhook storm

Each run: 30 s of UI load alone (10 requests/s of job pages and the root JSON), then 120 s of
200 webhooks/s (100 repositories, concurrency 256) with the same UI load running.

| Metric | Stock | Migrated |
|---|---|---|
| Webhooks accepted | 24,000 / 24,000 per run | 24,000 / 24,000 per run |
| Intake p50 / p99 (ms) | 2.74 / 5.18 | 2.00 / 3.51 (better) |
| Controller CPU during the 120 s storm | 90.6–93.2 s | 84.5–86.8 s |
| Controller CPU after the storm, until drained | 0 | 103.4–107.4 s |
| Services' CPU during the storm | 0.1 s | 18.1–19.1 s |
| GC time over the run | 0.044–0.059 s | 0.081–0.155 s |
| RSS at the end (MB) | 3,313–3,498 | 3,493–3,640 |
| Controller disk writes over the run (MB) | 5.0 | 5.4 |
| UI p50 / p99 during the storm (ms) | 28.1 / 37.7 | 29.6 / 39.5 |
| UI p50 / p99 in the quiet 30 s (ms) | 36.0 / 1,288 | 31.9 / 1,109 |
| `drain_s` | — | 645, 761, 633, 632, 629 |

The quiet-window p99 of about 1.1–1.3 s on both sides is the first requests after a controller
restart (cold Jelly and class loading). The p50 ranges overlap (stock 33.6–37.3 ms, migrated
31.1–37.0 ms), so the quiet window is the same.

**What `drain_s` measures.** On the migrated side, intake is `jr-events`, which stores each
webhook and answers at once. The adapter inside the controller then reads the events from
`jr-events` and re-posts each one to the controller's `github-webhook/` endpoint. `drain_s` is
the number of seconds from the end of the 120 s storm until `jr-events` `/status` reports
`queued + in_flight = 0`, polled once a second with a 900 s cap. The cap was never reached.

**Yes: forwarding takes more than 10 minutes.** 24,000 events took 120 s plus 629–761 s to
reach the controller. That is about 27–32 events/s (24,000 / 765 s = 31.4/s in run 1), against
an intake of 200/s. Every run ended with all 24,000 forwarded and 0 rejected, 0 failed and 0 held.

Why it is that slow, from the code at `3432f97`: the adapter has **one subscriber thread**, and
it handles one event at a time. It posts the event to the endpoint, waits for the answer, and
only then sends `Ack` and takes the next event (`EventsSubscriber`, `EventForwarder`). At 31/s,
one cycle takes about 32 ms. The stock endpoint itself answers in 2.3–2.9 ms at p50, so most of
the 32 ms is outside the endpoint's own handling. How it splits between the HTTP client, the
`Ack` round trip and the scheduling was not measured. The controller also spent more CPU for
the same work: about 190 s in total (storm plus drain) against about 91 s on stock, including
the same UI load on both sides.

**Did the backlog overlap and skew later runs? No.** The script waits for the drain to finish
before it records the final counters and moves on. All five `status-after` files show
`queued 0, in_flight 0`. The next run restarts the controller. Later runs and scenarios
therefore started with an empty queue.

**But it does skew this run's UI comparison.** During the 120 s storm, the migrated controller
received about 31 forwarded webhooks/s, while the stock controller received 200/s. The "same" UI
latency during the storm therefore compares stock under the full storm with migrated under about
one sixth of it. It does not show that the migrated controller handles a 200/s storm better.
What `DELIVER` actually buys is a fast, durable intake that a provider sees. The controller-side
work is spread over a longer time and, at this commit, costs more CPU per event.

### B7: fingerprint cleanup

`FingerprintStorage.get().iterateAndCleanupFingerprints(...)`, timed in the controller, page
cache dropped first. 10,800 records on each side.

| Metric | Stock (`FileFingerprintStorage`) | Migrated (`JrFingerprintStorage`) |
|---|---|---|
| Time (s) | 12.48 (12.24–12.85) | 39.29 (38.78–40.19) |
| Run 5 | 12.48 | 38.78 |
| Controller CPU (s) | 22.3–23.8 | 40.7–43.8 |
| Services' CPU (s) | 0.0 | 5.49–6.06 |
| Controller block reads (MB) | 166 | 75 |
| GC (s) | 0.029–0.032 | 0.013–0.040 |

Like the baseline, nothing is deleted on either side, because every record points at an
existing build. The run measures the scan.

The migrated scan is 3.1× slower, and the reason is in `JrFingerprintStorage` at `3432f97`. It
pages through the service's `List`. For **each id** it then calls `Fingerprint.load(id)`, which
makes one blocking `Load` RPC, and runs core's `cleanFingerprint`. That is 10,800 sequential
round trips. 39.3 s / 10,800 ≈ 3.6 ms per record, against about 1.2 ms per record for stock
file reads. The service's own `Load` is fast: 84 % of the 1,936 `Load` calls the service had recorded by B5 took
under 0.5 ms service-side. Most of the time is therefore round-trip and controller-side work:
gRPC client, protobuf decoding, then XStream unmarshalling of the returned XML. The controller
CPU nearly doubles. The `Load` count during B7 was not captured. 10,800 is what the code
implies, not a measured number.

## The two automatic rollbacks

Before the measured runs, the `jr-artifacts` adapter rolled itself back from `PRIMARY` twice,
using its default latency trigger (5 ms budget × 2 = 10 ms, judged over 15 minutes once 100 calls
are present):

1. During the 400 setup builds at 2 builds/s: "4 of 100 calls (4.00 %) in the last 15 min took
   longer" than 10 ms. `PRIMARY` → `VERIFY`. (A deliberate hidden-file test at `VERIFY` then
   moved it to `SHADOW`, as designed.) It was reset with `ArtifactsMigrationMonitor.reset()`.
2. During the warm-up of the first B5 attempt at 20 page reads/s: "73 of 800 calls (9.13 %)".
   That B5 attempt was discarded (raw data kept as `b5-discarded-artifacts-rollback`).

So all of B5, B6 and B7 ran with auto-rollback **off**, and the effective modes were checked
before and after every run. Two consequences:

- With default settings, this machine would not stay in `PRIMARY` under the B5 load. It would
  roll back to stock within the first minute. That is the safety net working as designed. It
  also means the ARTGET numbers above are what a user would see only if the trigger were turned
  off.
- The service-side p99 measured directly (0.6–3.3 ms in the baseline) does not predict the
  adapter-side time. The baseline's budget section has been corrected to say so.

## Other findings

- **The startup fingerprint sync skipped every record.** With `JrFingerprintStorage` selected,
  the startup sync ran while the adapter's health was still `UNKNOWN`. It skipped all 10,800
  records, and a manual `FingerprintSync.startAsync()` moved them. The 5 unverified logs (build 1
  of `c-01`…`c-05`) have the same cause: those builds started before health was `UP`. Commits
  `03690e1` ("Probe adapter services at startup before builds decide") and `fff4135` ("Make the
  fingerprint sync wait for the first health probe") on `main` target exactly this. They were
  **not** part of the code measured here, and this run does not verify them.
- **`jr-artifacts` made 400 `Delete` RPCs during setup**, one per build. What they delete was not
  investigated.
- **The GitHub plugin logs a `NullPointerException` (owner missing) for each driver payload,** on
  both sides alike. It comes from the synthetic payloads and does not separate the two sides.
- **`jstat` column labels.** The resource lines in the raw `.res` files label the five GC columns
  `ygc ygct fgc fgct gct`. On JDK 21 with G1 they are `FGC FGCT CGC CGCT GCT`. Only the last
  column (total GC time) is used in this report.

## Profiles

None. No profiler ran during the comparison, so every "why" above that is not a counter or a
line of code is labelled as a lead. The next step for the three worse pages is an
async-profiler `wall` profile of the controller and the service under the ARTGET and CTEXT load.

## Conclusion

At `3432f97`, moving logs, artifacts, fingerprints and webhook intake into the Rust services
**does not make this Jenkins faster for users**. It keeps everything working: all requests
succeeded and no read fell back to stock. Where a page does not touch a service it is the same.
Where it does, it is worse: artifact download 5.5× at p50, and console reads gain a constant
~45 ms p99 tail. Fingerprint cleanup is 3.1× slower because it makes one round trip per record.
Webhook intake is faster, but the controller takes about 6.3× longer to finish processing a storm,
because forwarding is serial.

These are fixable, and the counters say where:

1. The ARTGET service CPU (13.8 ms per MiB) and the constant p99 step on all three read paths.
   Profile first; check the delayed-ACK lead.
2. The serial forwarder in the `jr-events` adapter (~32 ms per event).
3. The per-record `Load` in `JrFingerprintStorage.iterateAndCleanupFingerprints`. A batch or
   streaming load would remove 10,800 round trips.
4. The adapter-side latency trigger, which rolls `jr-artifacts` back under ordinary load on this
   machine.

Re-run this comparison after those changes, at a commit that includes the startup health fix.

## Reproducibility and raw data

Raw results are kept on the benchmark VM under `~/bench-results/cmp/` and copied locally to
`bench/results/cmp/` (git-ignored): `b1/`, `b5/` (per-run driver JSON, `.res` resource lines,
adapter stats and service metrics before and after), `b6/` (`.drain`, `/status` before and after),
`b7/`, plus `cmp-proof-*.txt`, `cmp-setup.out`, `cmp-run.out` and `cmp-run2.out`. The discarded
B5 attempt is `b5-discarded-artifacts-rollback/`. Run dates: 2026-12-20 to 2026-12-22.
