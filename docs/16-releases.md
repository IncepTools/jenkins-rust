# 16. Releases

Status: **Accepted** · the release workflow exists; no version has been released yet

How a version of Jenkins Rust is numbered, built, published and checked. The mechanism is
[`.github/workflows/release.yml`](https://github.com/IncepTools/jenkins-rust/blob/main/.github/workflows/release.yml);
operators read the [operator guide](user-guide/README.md#install) to download and verify a
release.

## 16.1 What a release contains

One version number covers the whole repository: the four services, their images and the five
plugins are released together and tested together.

| Artifact | Where | Name |
|---|---|---|
| Service images, `linux/amd64` and `linux/arm64` | GitHub Container Registry | `ghcr.io/inceptools/jenkins-rust/<service>:<version>` |
| Service binaries, statically linked (musl) | GitHub Release asset | `<service>-<version>-<arch>-unknown-linux-musl.tar.gz` (binary, `LICENSE`, `config.example.toml`) |
| Adapter plugins | GitHub Release asset | `jr-common-adapter.hpi`, `jr-logd-adapter.hpi`, `jr-artifacts-adapter.hpi`, `jr-fingerprints-adapter.hpi`, `jr-events-adapter.hpi` |
| SBOM per binary archive and plugin (SPDX JSON, by syft) | GitHub Release asset | `<asset>.spdx.json` |
| Checksums of every asset | GitHub Release asset | `SHA256SUMS` |
| Keyless cosign signature of the checksums | GitHub Release asset | `SHA256SUMS.sigstore.json` |
| Build provenance (SLSA, `actions/attest-build-provenance`) | GitHub attestations; for images also the registry | — |
| Keyless cosign signature of each image index | the registry | — |
| SBOM and provenance of each image, by BuildKit | inside the image index (attestation manifests) | — |
| Release notes | GitHub Release body | the `CHANGELOG.md` section for the version, plus the image digests |

`<service>` is `jr-logd`, `jr-artifacts`, `jr-fingerprints` or `jr-events`. `<arch>` is
`x86_64` or `aarch64`. `jr-grpc` is not released on its own: `jr-common-adapter` bundles it.

Nothing is published to the Jenkins update center or to a Maven repository.

## 16.2 Versions

Versions follow [Semantic Versioning 2.0.0](https://semver.org/): `X.Y.Z`, or `X.Y.Z-pre` (for
example `X.Y.Z-rc.1`) for a pre-release. Build metadata (`+...`) is not allowed, because a `+` is
not valid in an image tag. The Git tag is the version with a `v` in front.

| Where | How the version gets there | In the source |
|---|---|---|
| Git tag | `vX.Y.Z`, made by the person releasing; it starts the workflow | — |
| Rust crates | `[workspace.package] version` in `Cargo.toml`; every crate inherits it. The services report it in `GetInfo` and `--version`. The workflow **fails** if it differs from the tag | changed in the release commit |
| Maven modules and plugins | `-Dchangelist=X.Y.Z` on the Maven command line ([CI-friendly versions](https://maven.apache.org/maven-ci-friendly.html)); every POM's `<version>` is `${changelist}`. The workflow checks that each `.hpi` manifest says `Plugin-Version: X.Y.Z` | stays `0.0.0-SNAPSHOT` |
| Images | tag `X.Y.Z`, plus the image digest; labels `org.opencontainers.image.version` and `.revision` | — |
| `CHANGELOG.md` | a `## [X.Y.Z] - YYYY-MM-DD` section; the workflow **fails** without one | changed in the release commit |

Why the Rust version is in the source and the Maven version is not: Cargo has no command-line
override for a package version, so `--version` and `GetInfo` only report the right number if
`Cargo.toml` says it. The plugin POMs already use `${changelist}`, so the release passes the
version in and the source never holds a release number that a later commit forgets to change.

Image tags are **immutable**: the workflow refuses to push a version tag that already exists.
There is no `latest` tag. Use the version tag, or better, the digest.

## 16.3 The workflow

| Trigger | What happens |
|---|---|
| Push of a tag `v*` | Build, test, publish (all jobs below) |
| **Run workflow** (`workflow_dispatch`) with a version | Dry run: build, test, SBOMs and checksums, kept as the `release-dist` workflow artifact. Nothing is pushed, signed, attested or released, and a version mismatch in `Cargo.toml` is only a warning |

| Job | Does | Permissions |
|---|---|---|
| `prepare` | Checks the version, that the tag is on `main`, that `Cargo.toml` matches, and extracts the release notes | `contents: read` |
| `rust-test` | `cargo test --workspace --all-features --locked` | `contents: read` |
| `adapters` | `./mvnw -B -ntp -Dchangelist=X.Y.Z verify`; keeps the five `.hpi` files | `contents: read` |
| `binaries` | `cargo auditable build --release --locked` for `x86_64` and `aarch64` musl, each on a native runner; checks the binaries are static | `contents: read` |
| `images` | Builds the four images per architecture on a native runner, with BuildKit SBOM and provenance; on a tag, pushes them by digest only | `contents: read`, `packages: write` |
| `assemble` | One SBOM per asset (syft), then `SHA256SUMS` | `contents: read` |
| `merge-images` (tag only) | Joins both architectures into one index per service under the version tag, signs it with cosign and attests its provenance | `packages: write`, `id-token: write`, `attestations: write` |
| `github-release` (tag only) | Attests the assets' provenance, signs `SHA256SUMS`, creates the GitHub Release | `contents: write`, `id-token: write`, `attestations: write` |

The workflow has no secrets beyond the automatic `GITHUB_TOKEN`; signing is keyless (Sigstore,
through the job's OIDC token). Third-party actions are pinned by commit SHA. Images get a version
tag only after every release asset is built, so a failed build leaves at most untagged image
digests behind.

**Signing depends on the repository's visibility.** Keyless cosign signatures are recorded in
the public Sigstore transparency log, which shows the repository and workflow names, and GitHub
attestations on a private repository need GitHub Enterprise Cloud. So on a public repository
every release is signed and attested. On a private one, the workflow signs and attests only when
the repository variable `RELEASE_SIGNING` is `true`; otherwise it warns, publishes without
signatures, attestations and `SHA256SUMS.sigstore.json`, and says so in the release notes.
BuildKit's own image SBOM and provenance are always included.

The arm64 jobs use the `ubuntu-24.04-arm` runner. If the repository's plan does not offer it,
set the repository variable `ARM64_RUNNER` to another arm64 runner label.

## 16.4 Release checklist

Before:

1. `main` is green: the Rust, Java adapters, Container images and Docs workflows.
2. Run the release workflow by hand on `main` with the coming version (dry run). It must pass.

The release commit, through a normal pull request:

1. In `CHANGELOG.md`, rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` and add a new, empty
   `## [Unreleased]` above it.
2. Set `version = "X.Y.Z"` under `[workspace.package]` in `Cargo.toml`, then run
   `cargo update --workspace` so `Cargo.lock` agrees (the builds use `--locked`).
3. Merge the pull request.

Tag and publish:

1. On the merge commit on `main`: `git tag -s vX.Y.Z -m "Jenkins Rust X.Y.Z"`, then
   `git push origin vX.Y.Z`.
2. Watch the Release workflow. If it fails before `merge-images`, nothing was published: fix,
   and release the next patch version (never move a tag that was pushed).

After:

1. Download the assets and check them as the
   [operator guide](user-guide/README.md#verify-a-download) says: `sha256sum -c`,
   `cosign verify-blob`, `gh attestation verify`.
2. Check one image: `cosign verify` and `gh attestation verify oci://...`.
3. Check that each image's GHCR package has the visibility you want (a new package is private
   by default).

## 16.5 What the owner sets up once

| Setting | Why |
|---|---|
| Settings → Actions → General → Workflow permissions | `GITHUB_TOKEN` must be allowed to get `contents: write` and `packages: write` when a job asks; the workflow asks per job |
| GHCR package visibility | The first release creates the four packages, private and linked to this repository through the `org.opencontainers.image.source` label. Make them public (Package settings) if operators pull without logging in |
| Tag protection (a ruleset on `v*`) | Only maintainers create release tags; nobody deletes or moves one |
| `RELEASE_SIGNING` variable | Only while the repository is private: `true` turns on cosign signing and attestations (read §16.3 first) |
| arm64 runners | `ubuntu-24.04-arm`, or set `ARM64_RUNNER` |
| Optional: immutable releases | Settings → General → Releases, so a published release's assets cannot be replaced |
