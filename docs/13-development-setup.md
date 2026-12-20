# 13. Development setup

Status: **Accepted**

Step-by-step instructions to install everything, build the project, run it, and work on it
day to day. There are three ways to get a working environment. Pick one:

| Option | Best for | Time |
|---|---|---|
| **A. Your own machine** (Linux, macOS, or Windows with WSL2) | Daily development | 10–20 min |
| **B. Dev container** (VS Code "Reopen in Container" or GitHub Codespaces) | Zero local setup; identical environment for everyone | 5–10 min (first build) |
| **C. Docker only** | Running `jr-logd` without installing Rust | 5 min |

---

## 13.1 What you need

| Tool | Version | Needed for | Required? |
|---|---|---|---|
| git | 2.30+ | Everything | Yes |
| Rust (via rustup) | stable, minimum 1.85 | Building Rust crates | Yes |
| C compiler + make | any recent (`gcc`/`clang`) | Building `zstd` (C library inside `jr-logd`), the `Makefile` | Yes |
| Python | 3.11+ | `tests/upstream` runner (uses `tomllib`) | Yes |
| cargo-deny | latest | Supply-chain checks (`make ci`) | Recommended |
| lychee | latest | Offline link check (`make test`) | Recommended |
| Node.js (npx) | LTS | Markdown lint | Recommended |
| Docker | recent | Container image, local stack | Recommended |
| JDK | 21 or 25 (Temurin) | Building Jenkins, Java adapters, upstream tests | For Jenkins work |
| Maven | 3.9+ | Same | For Jenkins work |
| KVM (`/dev/kvm`) | – | MicroVM work | For microVM work (Linux only) |

Check your machine at any time:

```bash
scripts/doctor.sh      # or: make doctor
```

It installs nothing. It shows ✓, ✗ (required and missing), or - (optional), with a hint for each.

---

## 13.2 Option A: your own machine

### Step 1: system packages

These need administrator rights, so run them yourself.

**Ubuntu / Debian**

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config git make python3 curl
```

**Fedora**

```bash
sudo dnf install -y gcc gcc-c++ make pkgconf-pkg-config git python3 curl
```

**macOS**

```bash
xcode-select --install          # C compiler, make, git
brew install python@3.12        # if python3 is older than 3.11
```

**Windows:** use **WSL2** with Ubuntu (`wsl --install -d Ubuntu`), then follow the Ubuntu steps
inside WSL. Native Windows builds aren't supported.

Optional, for Jenkins and adapter work: JDK 21 (for example `sudo apt-get install -y openjdk-21-jdk`
or [Temurin](https://adoptium.net/)) and Maven 3.9+.

### Step 2: get the code

```bash
git clone https://github.com/IncepTools/jenkins-rust.git
cd jenkins-rust

# Optional: upstream Jenkins source, pinned (large; only for Jenkins-internals work)
git submodule update --init --depth 1 jenkins
```

### Step 3: run the setup script

Look at what it will do first, then apply it:

```bash
scripts/setup.sh          # dry run: prints every step
scripts/setup.sh --yes    # or: make setup
```

It works at user level only and never uses `sudo`:

1. Installs **rustup** from <https://rustup.rs> if it is missing (into `~/.cargo` and `~/.rustup`).
2. Installs the toolchain named in `rust-toolchain.toml` (stable) with `rustfmt` and `clippy`.
3. Installs `cargo-deny`.
4. Turns on the project's git hooks (`git config core.hooksPath scripts/git-hooks`).
5. Downloads all crate dependencies (`cargo fetch`).

Open a new terminal afterwards (or run `. "$HOME/.cargo/env"`) so `cargo` is on your `PATH`.

Prefer doing it by hand? These commands are equivalent:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
. "$HOME/.cargo/env"
rustup toolchain install          # reads rust-toolchain.toml
rustup component add rustfmt clippy
cargo install --locked cargo-deny
make hooks
```

### Step 4: verify

```bash
make doctor      # every required line shows ✓
make check       # compiles the workspace (first run downloads and builds dependencies)
make test        # full suite: fmt, clippy, all tests, upstream manifest, docs links
```

On the first successful build, Cargo creates **`Cargo.lock`**. Commit it: the project ships
binaries, and the Docker build uses `--locked`.

### Step 5: run `jr-logd`

```bash
make run-logd                    # = cargo run -p jr-logd -- --config config/jr-logd.example.toml
```

In another terminal:

```bash
curl -i http://127.0.0.1:7410/healthz    # 200 OK: process is alive
curl -i http://127.0.0.1:7410/readyz     # 200 OK: storage is ready
```

Stop it with Ctrl-C; it shuts down gracefully. Log data goes to `data/jr-logd/` (git-ignored).
Turn on debug logs with `RUST_LOG=jr_logd=debug make run-logd`.

---

## 13.3 Option B: dev container

Needs Docker and VS Code with the *Dev Containers* extension, or a GitHub Codespace.

1. Open the repository in VS Code.
2. Run **"Dev Containers: Reopen in Container"**.
3. Wait for the first build. `postCreateCommand` runs `scripts/setup.sh --yes` automatically.
4. Use the same commands as Option A from Step 4 on (`make check`, `make test`, `make run-logd`).
   Port 7410 is forwarded.

The container has Rust, JDK 21 + Maven, Python 3.12, Node.js, and Docker-in-Docker
(`.devcontainer/devcontainer.json`). It has no KVM, so microVM work needs a Linux host.

---

## 13.4 Option C: Docker only

```bash
docker compose up --build          # or: make up; starts all four services
curl -i http://127.0.0.1:7410/healthz   # jr-logd; 7420, 7430, 7440 for the others
```

Or build and run the image directly:

```bash
make docker SERVICE=jr-logd        # docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=jr-logd -t jr-logd:dev .
docker run --rm -p 127.0.0.1:7410:7410 -v jr-logd-data:/var/lib/jr-logd jr-logd:dev
```

With a Jenkins test controller wired to the four services:

```bash
make up-jenkins                    # services + Jenkins LTS with the adapter plugins
# http://127.0.0.1:8080, user admin, password in .env.jenkins-admin-password (git-ignored)
docker compose --profile jenkins down   # stop; add -v to delete the volumes too
```

The controller image builds the adapters with JDK 21 inside Docker, so the host needs no JDK. It
is configured by `docker/jenkins/casc.yaml`: every adapter starts at its first stage (`SHADOW`,
or `OBSERVE` for events), so builds use stock storage and the services receive copies. The
OpenTelemetry plugin is installed too: the adapters relocate their protobuf and gRPC, so its older
protobuf cannot break them ([ADR-0006](adr/0006-relocate-protobuf-and-grpc-in-adapters.md)).

The image is multi-stage: it compiles with the official Rust image (Debian 13) and ships only the
binary on `distroless/cc-debian13`, pinned by digest, as a non-root user. Container configs are in
`config/<service>.container.toml`. The image build needs a committed `Cargo.lock` (see Step 4).

Scan the local images for known CVEs the way CI does (`.github/workflows/images.yml`):

```bash
make scan                          # Trivy in a container; HIGH and CRITICAL with a fix available
```

| Image | Rule |
|---|---|
| Service images | Must have no fixable HIGH or CRITICAL finding; CI fails otherwise |
| Jenkins test controller | Reported only. It inherits the upstream `jenkins/jenkins` base; the Dockerfile applies the Debian security updates that exist and removes the unused `git-lfs` |

Accepted findings live in `.trivyignore`, each with the reason it does not apply and when to
drop it. Dependabot moves the pinned base-image digests weekly.

### Stock and migrated controllers side by side (equivalence)

`make equivalence` checks the golden corpus with `jr-diff`
([migration plan §10.5](10-migration-plan.md#105-equivalence-verification)). It starts the compose
profile `equivalence`: a **stock** controller on `127.0.0.1:18080` with no adapter plugins, and a
**migrated** one on `127.0.0.1:18081` with every adapter at its furthest local stage, wired to its
own copies of the four services. It then creates the golden jobs on both, runs them, and runs
every scenario in `tests/equivalence/`.

```bash
make equivalence                   # fails if any scenario differs or could not be compared
# one report per scenario on stdout; JSON in target/equivalence/<scenario>.json
docker compose --profile equivalence down   # stop, keeping the volumes
```

The admin password is the same generated file as for `make up-jenkins`. Both controllers get a
768 MiB heap so they fit next to each other in Docker Desktop's default memory. The setup, the
coverage of the corpus and the last results are in
[tests/equivalence](https://github.com/IncepTools/jenkins-rust/blob/main/tests/equivalence/README.md).

---

## 13.5 Daily workflow

```bash
git switch -c my-change            # never work on main
# edit code…
make check CRATE=jr-logd           # tier 0: while coding (seconds)
make quick CRATE=jr-logd           # tier 1: before committing (fmt + clippy + crate tests)
git commit -s                      # hooks: fmt check + compile check, message format
make test                          # tier 2: before opening the pull request
git push                           # hook: fmt check + clippy + quick tests
```

The tiers are explained in [Rust guidelines §12.5](12-rust-guidelines.md#125-how-much-to-test-and-when),
and the coding rules in [§12.1](12-rust-guidelines.md#121-the-top-rules-always-follow-these).

### Git hooks (`scripts/git-hooks/`)

| Hook | Runs | Time |
|---|---|---|
| `pre-commit` | Only when Rust files are staged: `cargo fmt --check`, `cargo check`. Always: blocks `.env`/`*.pem`/`*.key`; warns if the `jenkins` submodule pointer is staged | Seconds |
| `commit-msg` | Subject ≤ 72 characters, no trailing full stop; warns without `Signed-off-by` | Instant |
| `pre-push` | fmt check, clippy, tests with 32 property cases | ~1 min |

Skip once in an emergency with `--no-verify`; CI still runs everything.

### Handy commands

| Command | What it does |
|---|---|
| `cargo c` | `check --workspace --all-targets` |
| `cargo lint` | clippy with `-D warnings` |
| `cargo t` | `test --workspace` |
| `cargo logd` | run `jr-logd` with the example config |
| `PROPTEST_CASES=5000 cargo test -p jr-logd --test model` | heavier property test for one crate |
| `cargo test -p jr-storage key::` | run only tests whose name matches |
| `cargo doc --workspace --no-deps --open` | API docs in the browser |
| `python3 tests/upstream/run_upstream_tests.py --list` | upstream Jenkins tests per component |

### Editor

VS Code picks up `.vscode/settings.json` (format on save, clippy as the checker, `jenkins/` and
`target/` excluded from indexing) and suggests the extensions in `.vscode/extensions.json`
(rust-analyzer, Even Better TOML, CodeLLDB, EditorConfig, markdownlint). Other editors: use
rust-analyzer with `check.command = "clippy"`, and EditorConfig support.

---

## 13.6 Project files reference

| File | Purpose |
|---|---|
| `Cargo.toml` | Workspace members, shared dependency versions, shared lints, release profile |
| `Cargo.lock` | Exact dependency versions (created on first build; commit it) |
| `rust-toolchain.toml` | Toolchain channel and components |
| `rustfmt.toml`, `clippy.toml` | Formatting and lint configuration |
| `deny.toml` | Allowed licences, advisories, sources (`cargo deny check`) |
| `.cargo/config.toml` | Cargo aliases and default `PROPTEST_CASES` |
| `Makefile` | Tiered checks, setup, run and Docker targets (`make help`) |
| `scripts/setup.sh`, `scripts/doctor.sh` | One-time setup; environment check |
| `scripts/git-hooks/` | pre-commit, commit-msg, pre-push |
| `.devcontainer/devcontainer.json` | Dev container / Codespaces environment |
| `.vscode/` | Shared editor settings and extension recommendations |
| `docker/jr-service.Dockerfile`, `compose.yaml`, `.dockerignore` | Container image (one per service, `SERVICE` build argument) and local stack |
| `config/*.toml` | Example and container service configs |
| `.github/workflows/` | CI: docs checks, Rust checks |
| `.editorconfig`, `.gitattributes` | Whitespace and line-ending rules for every editor |

---

## 13.7 Troubleshooting

| Problem | Fix |
|---|---|
| `cargo: command not found` after setup | Open a new terminal or run `. "$HOME/.cargo/env"` |
| `error: linker 'cc' not found`, or `zstd-sys` fails to build | Install the C toolchain (Step 1) |
| `failed to run custom build command for zstd-sys` on macOS | `xcode-select --install` |
| Clippy errors you didn't touch | Your toolchain is newer than CI's: `rustup update`, then fix or report the new lint |
| `tomllib` import error | Python is older than 3.11: install a newer `python3` |
| Docker build fails at `--locked` | Commit `Cargo.lock` (generated by the first `make check`) |
| `/dev/kvm` exists but no access | `sudo usermod -aG kvm $USER`, then log out and in again |
| `jenkins/` is empty | `git submodule update --init --depth 1 jenkins` |
| Port 7410 already in use | Change `listen` in your config file |
| Hooks don't run | `make hooks`, then check `git config core.hooksPath` |
| `Unknown packaging: hpi` when building a Java adapter with Ubuntu/Debian's `maven` package | Use the Maven wrapper: `./mvnw -B -ntp verify` in the adapter folder. The distribution package ships Eclipse Sisu 0.3.5, which does not load the `hpi` packaging that `maven-hpi-plugin` registers; Apache Maven (Sisu 1.0.0) does. See [`java-adapters/README.md`](https://github.com/IncepTools/jenkins-rust/blob/main/java-adapters/README.md#build) |
