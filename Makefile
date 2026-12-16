# Tiered checks: run the smallest tier that fits what you are doing.
#   make check    tier 0  while coding         seconds   compile errors only, changed crate
#   make quick    tier 1  before each commit   < 1 min   fmt + clippy + tests of changed crate
#   make test     tier 2  before a pull request minutes  whole workspace + docs + manifest
#   make ci       tier 3  what CI runs          minutes  tier 2 + cargo-deny
#   make nightly  tier 4  scheduled / releases  long     heavy property tests + upstream Jenkins tests
#
# Pick the crate with CRATE=..., e.g. `make quick CRATE=jr-logd`. Default: the whole workspace.

CRATE ?=
PKG := $(if $(CRATE),-p $(CRATE),--workspace)
CARGO ?= cargo

.PHONY: help setup doctor hooks check quick test ci nightly fmt clippy docs-check manifest-check deny run-logd docker-logd up clean

help:
	@sed -n '1,8p' Makefile
	@echo
	@echo "Setup:   make setup (dry run: scripts/setup.sh) | make doctor | make hooks"
	@echo "Run:     make run-logd | make docker-logd | make up"

setup:
	scripts/setup.sh --yes

doctor:
	scripts/doctor.sh

hooks:
	git config core.hooksPath scripts/git-hooks
	@echo "git hooks installed (scripts/git-hooks)"

check:
	$(CARGO) check $(PKG) --all-targets

fmt:
	$(CARGO) fmt --all

clippy:
	$(CARGO) clippy $(PKG) --all-targets -- -D warnings

quick: fmt clippy
	PROPTEST_CASES=32 $(CARGO) test $(PKG)

manifest-check:
	@if [ -f jenkins/pom.xml ]; then python3 tests/upstream/run_upstream_tests.py --check; \
	else echo "skip: jenkins/ submodule not checked out (git submodule update --init --depth 1 jenkins)"; fi

docs-check:
	@command -v lychee >/dev/null && lychee --offline --include-fragments --exclude-path jenkins --no-progress "**/*.md" \
	  || echo "skip: lychee not installed (link check runs in CI)"

test:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings
	$(CARGO) test --workspace
	$(MAKE) manifest-check docs-check

deny:
	$(CARGO) deny check

ci: test deny

nightly:
	PROPTEST_CASES=20000 $(CARGO) test --workspace --release
	@for c in jr-logd jr-artifacts jr-fingerprints jr-history jr-microvm-cloud; do \
	  python3 tests/upstream/run_upstream_tests.py --component $$c --run || exit 1; done

run-logd:
	$(CARGO) run -p jr-logd -- --config config/jr-logd.example.toml

docker-logd:
	docker build -f docker/jr-logd.Dockerfile -t jr-logd:dev .

up:
	docker compose up --build

clean:
	$(CARGO) clean
