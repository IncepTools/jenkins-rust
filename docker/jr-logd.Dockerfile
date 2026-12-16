# Build:  docker build -f docker/jr-logd.Dockerfile -t jr-logd:dev .
# Run:    docker run --rm -p 7410:7410 -p 7411:7411 -v jr-logd-data:/var/lib/jr-logd jr-logd:dev
#
# Multi-stage: compile with the full Rust toolchain, ship only the binary on a minimal,
# non-root base image (no shell, no package manager).

FROM rust:1-bookworm AS build
WORKDIR /src
# Uses the image's Rust (rust-toolchain.toml is not copied, so nothing extra is downloaded).
# --locked: the build must use the committed Cargo.lock exactly (reproducible images).
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
# jr-proto's build script compiles the .proto contracts (pure Rust, no protoc needed).
COPY proto ./proto
# .git is not in the build context; pass the commit for GetInfo:
#   docker build --build-arg JR_GIT_COMMIT=$(git rev-parse --short=12 HEAD) ...
ARG JR_GIT_COMMIT=unknown
ENV JR_GIT_COMMIT=${JR_GIT_COMMIT}
RUN cargo build --release --locked -p jr-logd

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/jr-logd /usr/local/bin/jr-logd
COPY config/jr-logd.container.toml /etc/jr-logd/config.toml
ENV JR_LOGD_CONFIG=/etc/jr-logd/config.toml
# 7410: health and metrics (HTTP). 7411: gRPC API.
EXPOSE 7410 7411
VOLUME ["/var/lib/jr-logd"]
USER nonroot
ENTRYPOINT ["/usr/local/bin/jr-logd"]
