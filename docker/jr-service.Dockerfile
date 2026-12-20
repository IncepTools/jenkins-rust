# One image definition for every Rust service. SERVICE picks the binary and its container config.
# Build:  docker build -f docker/jr-service.Dockerfile --build-arg SERVICE=jr-logd -t jr-logd:dev .
# Run:    docker run --rm -p 7410:7410 -p 7411:7411 -v jr-logd-data:/var/lib/jr-logd jr-logd:dev
#
# Multi-stage: compile with the full Rust toolchain, ship only the binary on a minimal,
# non-root base image (no shell, no package manager). The build stage does not depend on SERVICE,
# so the four images share one compile.

FROM rust:1-bookworm AS build
WORKDIR /src
# Uses the image's Rust (rust-toolchain.toml is not copied, so nothing extra is downloaded).
# --locked: the build must use the committed Cargo.lock exactly (reproducible images).
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
# The workspace lists bench/ crates as members; copy their manifests and sources so cargo can
# resolve the workspace. They are not built.
COPY bench/gen ./bench/gen
COPY bench/driver ./bench/driver
# jr-proto's build script compiles the .proto contracts (pure Rust, no protoc needed).
COPY proto ./proto
# .git is not in the build context; pass the commit for GetInfo:
#   docker build --build-arg JR_GIT_COMMIT=$(git rev-parse --short=12 HEAD) ...
ARG JR_GIT_COMMIT=unknown
ENV JR_GIT_COMMIT=${JR_GIT_COMMIT}
RUN cargo build --release --locked -p jr-logd -p jr-artifacts -p jr-fingerprints -p jr-events
# An empty data directory owned by the distroless "nonroot" user (65532). Without it a new named
# volume is created owned by root, and the service cannot write to it.
RUN mkdir -p /empty-data && chown 65532:65532 /empty-data

FROM gcr.io/distroless/cc-debian12:nonroot
# jr-logd, jr-artifacts, jr-fingerprints or jr-events.
ARG SERVICE=jr-logd
COPY --from=build /src/target/release/${SERVICE} /usr/local/bin/jr-service
COPY config/${SERVICE}.container.toml /etc/jr/config.toml
COPY --from=build --chown=65532:65532 /empty-data /var/lib/${SERVICE}
# Ports: jr-logd 7410/7411, jr-artifacts 7420/7421, jr-fingerprints 7430/7431,
# jr-events 7440/7441 and webhooks on 7442. The first of each pair is health and metrics (HTTP),
# the second the gRPC API.
USER nonroot
ENTRYPOINT ["/usr/local/bin/jr-service", "--config", "/etc/jr/config.toml"]
