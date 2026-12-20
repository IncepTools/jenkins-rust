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
# Optional cargo features (for example jr-storage's object-store backend) are built and tested
# too. Cloud features compile their HTTP clients; tests never contact a real cloud service.
FEATURES ?= --all-features
CARGO ?= cargo

.PHONY: help setup doctor hooks check quick test ci nightly fmt clippy docs-check manifest-check deny coverage run-logd run-artifacts run-fingerprints run-events docker docker-logd up up-jenkins scan clean

help:
	@sed -n '1,8p' Makefile
	@echo
	@echo "Setup:   make setup (dry run: scripts/setup.sh) | make doctor | make hooks"
	@echo "Run:     make run-logd | make run-artifacts | make run-fingerprints | make run-events | make docker SERVICE=<name> | make up | make up-jenkins"

setup:
	scripts/setup.sh --yes

doctor:
	scripts/doctor.sh

hooks:
	git config core.hooksPath scripts/git-hooks
	@echo "git hooks installed (scripts/git-hooks)"

check:
	$(CARGO) check $(PKG) $(FEATURES) --all-targets

fmt:
	$(CARGO) fmt --all

clippy:
	$(CARGO) clippy $(PKG) $(FEATURES) --all-targets -- -D warnings

quick: fmt clippy
	PROPTEST_CASES=32 $(CARGO) test $(PKG) $(FEATURES)

manifest-check:
	@if [ -f jenkins/pom.xml ]; then python3 tests/upstream/run_upstream_tests.py --check; \
	else echo "skip: jenkins/ submodule not checked out (git submodule update --init --depth 1 jenkins)"; fi

docs-check:
	@command -v lychee >/dev/null && lychee --offline --include-fragments --exclude-path jenkins --no-progress "**/*.md" \
	  || echo "skip: lychee not installed (link check runs in CI)"

test:
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace $(FEATURES) --all-targets -- -D warnings
	$(CARGO) test --workspace $(FEATURES)
	$(MAKE) manifest-check docs-check

deny:
	$(CARGO) deny check

# Line coverage per file. Needs: cargo install cargo-llvm-cov; rustup component add llvm-tools-preview
coverage:
	$(CARGO) llvm-cov $(PKG) $(FEATURES) --locked --summary-only

ci: test deny

nightly:
	PROPTEST_CASES=20000 $(CARGO) test --workspace $(FEATURES) --release
	@for c in jr-logd jr-artifacts jr-fingerprints jr-history jr-microvm-cloud; do \
	  python3 tests/upstream/run_upstream_tests.py --component $$c --run || exit 1; done

run-logd:
	$(CARGO) run -p jr-logd -- --config config/jr-logd.example.toml

run-artifacts:
	$(CARGO) run -p jr-artifacts -- --config config/jr-artifacts.example.toml

run-fingerprints:
	$(CARGO) run -p jr-fingerprints -- --config config/jr-fingerprints.example.toml

run-events:
	$(CARGO) run -p jr-events -- --config config/jr-events.example.toml

# make docker SERVICE=jr-artifacts builds one service image; docker-logd is kept as a shortcut.
SERVICE ?= jr-logd
docker:
	docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=$(SERVICE) -t $(SERVICE):dev .

docker-logd:
	$(MAKE) docker SERVICE=jr-logd

up:
	docker compose up --build

# The four services plus a Jenkins test controller with the adapters (compose profile "jenkins").
# The admin password is generated once into a git-ignored file and never printed. No trailing
# newline: JCasC's readFile keeps it as part of the password.
up-jenkins:
	@test -s .env.jenkins-admin-password || (umask 077; openssl rand -base64 24 | tr -d '\n' > .env.jenkins-admin-password)
	docker compose --profile jenkins up --build -d
	@echo "Jenkins: http://127.0.0.1:8080  user: admin  password: in .env.jenkins-admin-password"

# Scan the local images (make up-jenkins builds them) the way CI does: HIGH and CRITICAL with a
# fix available, minus the reviewed entries in .trivyignore. Runs Trivy in a container.
TRIVY_IMAGE ?= aquasec/trivy:0.77.0
SCAN_IMAGES ?= jr-logd:dev jr-artifacts:dev jr-fingerprints:dev jr-events:dev jr-jenkins:dev
scan:
	@for i in $(SCAN_IMAGES); do echo "== $$i"; \
	  docker run --rm -v /var/run/docker.sock:/var/run/docker.sock -v trivy-cache:/root/.cache \
	    -v "$(CURDIR)/.trivyignore:/.trivyignore:ro" $(TRIVY_IMAGE) image -q --scanners vuln \
	    --severity HIGH,CRITICAL --ignore-unfixed --ignorefile /.trivyignore --timeout 30m $$i; \
	done

clean:
	$(CARGO) clean
