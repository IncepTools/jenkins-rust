#!/usr/bin/env bash
# Checks that this machine has what the project needs. Read-only: installs nothing.
# Usage: scripts/doctor.sh        (exit code 1 if a required tool is missing)
set -uo pipefail

RED=$'\e[31m'; GREEN=$'\e[32m'; YELLOW=$'\e[33m'; DIM=$'\e[2m'; RESET=$'\e[0m'
[ -t 1 ] || { RED=; GREEN=; YELLOW=; DIM=; RESET=; }
missing=0

# version_ge A B  -> true if version A >= B (dot-separated numbers)
version_ge() { [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n1)" = "$2" ]; }

# check <required|optional> <name> <min-version or -> <command printing version> <hint>
check() {
  local level=$1 name=$2 min=$3 cmd=$4 hint=$5 out ver
  if out=$(eval "$cmd" 2>/dev/null) && [ -n "$out" ]; then
    ver=$(printf '%s' "$out" | grep -oE '[0-9]+(\.[0-9]+)+' | head -n1)
    if [ "$min" != "-" ] && [ -n "$ver" ] && ! version_ge "$ver" "$min"; then
      printf '%s✗ %-16s %s (need >= %s)%s  %s%s%s\n' "$RED" "$name" "$ver" "$min" "$RESET" "$DIM" "$hint" "$RESET"
      [ "$level" = required ] && missing=1
    else
      printf '%s✓ %-16s%s %s\n' "$GREEN" "$name" "$RESET" "${ver:-ok}"
    fi
  elif [ "$level" = required ]; then
    printf '%s✗ %-16s missing%s  %s%s%s\n' "$RED" "$name" "$RESET" "$DIM" "$hint" "$RESET"; missing=1
  else
    printf '%s- %-16s not found (optional)%s  %s%s%s\n' "$YELLOW" "$name" "$RESET" "$DIM" "$hint" "$RESET"
  fi
}

echo "Required for Rust development"
check required git      2.30 "git --version"            "install git"
check required rustc    1.85 "rustc --version"          "scripts/setup.sh --yes (installs rustup)"
check required cargo    -    "cargo --version"          "comes with rustup"
check required rustfmt  -    "rustfmt --version"        "rustup component add rustfmt"
check required clippy   -    "cargo clippy --version"   "rustup component add clippy"
check required cc       -    "cc --version"             "C compiler for zstd: apt install build-essential / xcode-select --install"
check required make     -    "make --version"           "apt install make"
check required python3  3.11 "python3 --version"        "needed by tests/upstream (tomllib)"

echo
echo "Recommended tools"
check optional cargo-deny -  "cargo deny --version"     "cargo install --locked cargo-deny"
check optional lychee     -  "lychee --version"         "cargo install --locked lychee (link check)"
check optional node/npx   -  "npx --version"            "Node.js, for markdownlint"
check optional docker     -  "docker --version"         "container builds and local stack"

echo
echo "Needed for Jenkins / Java adapter work"
check optional java     21   "java -version 2>&1"       "JDK 21 or 25 (Temurin)"
check optional mvn      3.9  "mvn -v"                   "Maven 3.9+"

echo
echo "Needed for microVM work (Linux only)"
if [ -e /dev/kvm ]; then
  if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then echo "${GREEN}✓ /dev/kvm${RESET}         usable"
  else echo "${YELLOW}- /dev/kvm${RESET}         exists but no access ${DIM}sudo usermod -aG kvm \$USER, then log in again${RESET}"; fi
else
  echo "${YELLOW}- /dev/kvm${RESET}         not available (optional) ${DIM}bare metal or nested virtualisation needed${RESET}"
fi

echo
echo "Repository"
if [ -f jenkins/pom.xml ]; then echo "${GREEN}✓ jenkins/${RESET}         submodule checked out"
else echo "${YELLOW}- jenkins/${RESET}         submodule not checked out (optional) ${DIM}git submodule update --init --depth 1 jenkins${RESET}"; fi
if [ "$(git config --get core.hooksPath 2>/dev/null)" = "scripts/git-hooks" ]; then echo "${GREEN}✓ git hooks${RESET}       installed"
else echo "${YELLOW}- git hooks${RESET}       not installed ${DIM}make hooks${RESET}"; fi

echo
if [ "$missing" -ne 0 ]; then echo "${RED}Some required tools are missing. See docs/13-development-setup.md.${RESET}"; exit 1; fi
echo "${GREEN}All required tools are present.${RESET} Next: make check"
