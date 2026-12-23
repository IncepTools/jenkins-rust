//! Compiles `proto/jr/**/*.proto` into Rust with `protox` (a pure-Rust protobuf compiler) and
//! `tonic-prost-build`. No system `protoc` is needed.

use std::path::PathBuf;

const PROTOS: &[&str] = &[
    "jr/common/v1/info.proto",
    "jr/logd/v1/logd.proto",
    "jr/artifacts/v1/artifacts.proto",
    "jr/fingerprints/v1/fingerprints.proto",
    "jr/events/v1/events.proto",
    "jr/history/v1/history.proto",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?).join("../../proto");
    for proto in PROTOS {
        println!("cargo:rerun-if-changed={}", root.join(proto).display());
    }
    let fds = protox::compile(PROTOS, [&root])?;
    tonic_prost_build::configure()
        .build_client(true)
        .build_server(true)
        // Artifact bytes are sent as slices of the verified chunk, without a copy per message.
        .bytes(".jr.artifacts.v1.ReadResponse.data")
        .compile_fds(fds)?;
    Ok(())
}
