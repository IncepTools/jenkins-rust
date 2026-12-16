#!/usr/bin/env bash
# One-time developer setup. Safe to re-run.
#
#   scripts/setup.sh           show what would be done (dry run)
#   scripts/setup.sh --yes     do it
#
# What it does (user-level only, never uses sudo):
#   1. installs the Rust toolchain with rustup if missing (official installer from https://rustup.rs)
#   2. installs the toolchain pinned in rust-toolchain.toml, with rustfmt and clippy
#   3. installs cargo-deny (supply-chain checks)
#   4. installs the project's git hooks (core.hooksPath = scripts/git-hooks)
#   5. fetches dependencies (cargo fetch)
# System packages (C compiler, make, JDK, Maven, Docker) need sudo: the script prints the
# command for your OS instead of running it.
set -euo pipefail
cd "$(dirname "$0")/.."

APPLY=0
[ "${1:-}" = "--yes" ] && APPLY=1

run() {
  echo "+ $*"
  if [ "$APPLY" -eq 1 ]; then "$@"; fi
}

echo "== System packages (run yourself, needs sudo) =="
if [ -f /etc/debian_version ]; then
  echo "sudo apt-get update && sudo apt-get install -y build-essential pkg-config git make python3 curl"
elif [ -f /etc/fedora-release ]; then
  echo "sudo dnf install -y gcc gcc-c++ make pkgconf-pkg-config git python3 curl"
elif [ "$(uname -s)" = Darwin ]; then
  echo "xcode-select --install   # C compiler, make, git"
  echo "brew install python@3.12"
else
  echo "Install: a C compiler, make, git, python3 >= 3.11, curl"
fi
echo

echo "== Rust toolchain =="
if ! command -v rustup >/dev/null 2>&1; then
  echo "rustup not found: installing from https://rustup.rs (user-level, ~/.cargo and ~/.rustup)"
  if [ "$APPLY" -eq 1 ]; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
  else
    echo "+ curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none"
  fi
fi
# With no arguments, rustup installs the toolchain named in rust-toolchain.toml (rustup >= 1.28).
run rustup toolchain install
run rustup component add rustfmt clippy

echo
echo "== Cargo tools =="
if ! cargo deny --version >/dev/null 2>&1; then run cargo install --locked cargo-deny; else echo "cargo-deny already installed"; fi

echo
echo "== Git hooks =="
run git config core.hooksPath scripts/git-hooks

echo
echo "== Dependencies =="
run cargo fetch

echo
if [ "$APPLY" -eq 1 ]; then
  scripts/doctor.sh || true
  echo "Done. Next: make check && make test"
else
  echo "Dry run only. Re-run with --yes to apply."
fi
