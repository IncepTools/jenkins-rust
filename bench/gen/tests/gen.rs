//! Generator tests: determinism, preset counts, well-formed XML, and a golden listing of the
//! tiny preset.

// Test failures report by panicking.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::case_sensitive_file_extension_comparisons,
    clippy::cast_possible_truncation
)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use jr_bench_gen::logs::{MAX_NOTE_PAYLOAD, NOTE_MAC_LEN};
use jr_bench_gen::{LogShape, Preset, Spec, generate};
use sha2::{Digest, Sha256};

/// Every file under `root`: relative path → content.
fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, root: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn gen_into(spec: &Spec, seed: u64) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    generate(spec, seed, &home).unwrap();
    (dir, home)
}

fn listing(files: &BTreeMap<String, Vec<u8>>) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    for (path, bytes) in files {
        for b in Sha256::digest(bytes) {
            let _ = write!(s, "{b:02x}");
        }
        let _ = writeln!(s, " {:>7} {path}", bytes.len());
    }
    s
}

#[test]
fn same_seed_gives_identical_output() {
    let spec = Spec::preset(Preset::Tiny);
    let (_a, home_a) = gen_into(&spec, 42);
    let (_b, home_b) = gen_into(&spec, 42);
    assert_eq!(files(&home_a), files(&home_b));
}

#[test]
fn different_seed_gives_different_output() {
    let spec = Spec::preset(Preset::Tiny);
    let (_a, home_a) = gen_into(&spec, 1);
    let (_b, home_b) = gen_into(&spec, 2);
    assert_ne!(files(&home_a), files(&home_b));
}

#[test]
fn counts_match_the_spec() {
    let mut spec = Spec::preset(Preset::Tiny);
    spec.jobs = 25;
    spec.folders = 6;
    spec.builds_per_job = 3;
    spec.artifacts_per_build = 2;
    spec.fingerprints = 40;
    let (_d, home) = gen_into(&spec, 7);
    let summary = generate(&spec, 7, &home.with_file_name("again")).unwrap();
    assert_eq!(summary.folders, 6);
    assert_eq!(summary.pipeline_jobs + summary.freestyle_jobs, 25);
    assert_eq!(summary.builds, 75);
    assert_eq!(summary.artifacts, 150);
    assert_eq!(summary.fingerprints, 40);

    let all = files(&home);
    let count = |pred: &dyn Fn(&str) -> bool| all.keys().filter(|p| pred(p)).count();
    assert_eq!(count(&|p| p.ends_with("/build.xml")), 75);
    assert_eq!(count(&|p| p.ends_with("/nextBuildNumber")), 25);
    assert_eq!(count(&|p| p.contains("/archive/target/artifact-")), 150);
    assert_eq!(count(&|p| p.starts_with("fingerprints/")), 40);
    // Folders and jobs both have config.xml.
    assert_eq!(count(&|p| p.ends_with("config.xml")), 31);
    for (path, bytes) in &all {
        if path.ends_with("nextBuildNumber") {
            assert_eq!(bytes, b"4\n");
        }
        if path.contains("/archive/") {
            assert_eq!(bytes.len(), 1024);
        }
        if path.starts_with("fingerprints/") {
            // fingerprints/xx/yy/<28 hex>.xml
            let parts: Vec<&str> = path.split('/').collect();
            assert_eq!(parts.len(), 4, "{path}");
            assert_eq!(parts[1].len(), 2);
            assert_eq!(parts[2].len(), 2);
            assert_eq!(parts[3].len(), 28 + 4);
        }
    }
}

#[test]
fn folder_depth_is_bounded() {
    let mut spec = Spec::preset(Preset::Tiny);
    spec.folders = 50;
    spec.jobs = 50;
    spec.builds_per_job = 0;
    spec.max_folder_depth = 2;
    let (_d, home) = gen_into(&spec, 3);
    for path in files(&home).keys() {
        let depth = path.matches("jobs/").count();
        // At most two folder levels plus the job itself.
        assert!(depth <= 3, "{path}");
    }
}

#[test]
fn every_xml_file_is_well_formed() {
    let mut spec = Spec::preset(Preset::Tiny);
    spec.jobs = 10;
    spec.pipeline_percent = 50;
    let (_d, home) = gen_into(&spec, 5);
    let mut seen = 0;
    for (path, bytes) in files(&home) {
        if !path.ends_with(".xml") {
            continue;
        }
        let mut reader = quick_xml::Reader::from_reader(bytes.as_slice());
        let mut buf = Vec::new();
        let mut depth: i32 = 0;
        let mut root = None;
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(quick_xml::events::Event::Start(e)) => {
                    if depth == 0 {
                        root = Some(String::from_utf8_lossy(e.name().as_ref()).into_owned());
                    }
                    depth += 1;
                }
                Ok(quick_xml::events::Event::End(_)) => depth -= 1,
                Ok(quick_xml::events::Event::Eof) => break,
                Ok(_) => {}
                Err(e) => panic!("{path}: {e}"),
            }
            buf.clear();
        }
        assert_eq!(depth, 0, "{path}: unbalanced");
        let root = root.unwrap();
        let expected: &[&str] = if path.starts_with("fingerprints/") {
            &["fingerprint"]
        } else if path.ends_with("flowNodeStore.xml") {
            &["linked-hash-map"]
        } else if path.ends_with("build.xml") {
            &["build", "flow-build"]
        } else {
            &[
                "project",
                "flow-definition",
                "com.cloudbees.hudson.plugins.folder.Folder",
            ]
        };
        assert!(expected.contains(&root.as_str()), "{path}: root {root}");
        seen += 1;
    }
    assert!(seen > 20);
}

#[test]
fn log_shapes_and_pipeline_index() {
    for shape in [LogShape::Plain, LogShape::Ansi, LogShape::Pipeline] {
        let mut spec = Spec::preset(Preset::Tiny);
        spec.log_shape = shape;
        spec.pipeline_percent = 100;
        let (_d, home) = gen_into(&spec, 9);
        let all = files(&home);
        let logs: Vec<(&String, &Vec<u8>)> =
            all.iter().filter(|(p, _)| p.ends_with("/log")).collect();
        assert_eq!(logs.len(), 8);
        for (path, log) in &logs {
            let has_esc = log.contains(&0x1b);
            let has_note = log.windows(7).any(|w| w == b"\x1b[8mha:");
            match shape {
                LogShape::Plain => assert!(!has_esc, "{path}"),
                LogShape::Ansi => assert!(!has_note, "{path}"),
                LogShape::Pipeline => assert!(has_note, "{path}"),
            }
            assert!(log.ends_with(b"Finished: SUCCESS\n") || log.ends_with(b"Finished: FAILURE\n"));
            // Size is within 50%..150% of the average plus fixed head and tail lines.
            assert!(
                log.len() >= 700 && log.len() <= 3 * 1024 + 2048,
                "{path}: {}",
                log.len()
            );
            // log-index points at the sh step's output.
            let index_path = path.replace("/log", "/log-index");
            let index = String::from_utf8(all[&index_path].clone()).unwrap();
            let mut lines = index.lines();
            let (start, node) = lines.next().unwrap().split_once(' ').unwrap();
            assert_eq!(node, "5");
            let start: usize = start.parse().unwrap();
            assert!(log[start..].starts_with(b"+ make all\n"), "{path}");
            let end: usize = lines.next().unwrap().parse().unwrap();
            assert!(end > start && end <= log.len());
        }
    }
}

/// Strict standard base64 decoding (`java.util.Base64.getDecoder()`), or `None`.
fn decode_base64(text: &[u8]) -> Option<Vec<u8>> {
    const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    if text.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::new();
    for group in text.chunks(4) {
        let pad = group.iter().rev().take_while(|b| **b == b'=').count();
        let mut n: u32 = 0;
        for (i, c) in group.iter().enumerate() {
            let v = if i >= 4 - pad {
                0
            } else {
                B64.iter().position(|b| b == c)? as u32
            };
            n = (n << 6) | v;
        }
        let bytes = n.to_be_bytes();
        out.extend_from_slice(&bytes[1..4 - pad]);
    }
    Some(out)
}

/// What `hudson.console.ConsoleNote.readFrom` would allocate for one encoded note body (the
/// text between `PREAMBLE_STR` and `POSTAMBLE_STR`): `(macSz, sz)`. Like `readFrom`, it reads
/// the length fields before anything else, so a huge `sz` is reported as such. Panics if a
/// length is out of bounds or the note isn't well-formed: strict base64, the signed layout,
/// and a payload length that matches the bytes present.
fn read_note(body: &[u8], max_mac: usize, max_payload: usize) -> (usize, usize) {
    // The length fields first, from the whole base64 groups (Java decodes as a stream).
    let head = decode_base64(&body[..body.len() / 4 * 4]).expect("note body is not base64");
    let int = |raw: &[u8], at: usize| i32::from_be_bytes(raw[at..at + 4].try_into().unwrap());
    // readFrom: macSz = -readInt(); > 0 means the signed format.
    let mac_sz = -i64::from(int(&head, 0));
    assert!(
        mac_sz > 0 && mac_sz <= i64::try_from(max_mac).unwrap(),
        "MAC length {mac_sz} out of bounds"
    );
    let mac_sz = usize::try_from(mac_sz).unwrap();
    assert!(
        head.len() >= 4 + mac_sz + 4,
        "note shorter than its MAC field"
    );
    let sz = int(&head, 4 + mac_sz);
    assert!(
        sz >= 0 && usize::try_from(sz).unwrap() <= max_payload,
        "payload length {sz} out of bounds (readFrom would allocate it)"
    );
    let sz = usize::try_from(sz).unwrap();
    let raw = decode_base64(body).expect("note body is not strict base64");
    assert_eq!(
        raw.len(),
        4 + mac_sz + 4 + sz,
        "payload length field doesn't match the bytes present"
    );
    (mac_sz, sz)
}

/// Regression: the generator once wrote random base64 after the preamble, so the payload
/// length Jenkins decodes was random and `readFrom` allocated up to 2 GiB per note. Every note
/// must now be well-formed, with a 32-byte MAC field and a payload of at most 256 bytes.
#[test]
fn console_notes_are_well_formed_and_bounded() {
    let mut notes = 0;
    for seed in 0..8 {
        let mut spec = Spec::preset(Preset::Tiny);
        spec.log_shape = LogShape::Pipeline;
        spec.pipeline_percent = 100;
        let (_d, home) = gen_into(&spec, seed);
        for (path, log) in files(&home) {
            if !path.ends_with("/log") {
                continue;
            }
            let mut rest = log.as_slice();
            while let Some(at) = rest.windows(7).position(|w| w == b"\x1b[8mha:") {
                let after = &rest[at + 7..];
                let end = after
                    .windows(4)
                    .position(|w| w == b"\x1b[0m")
                    .unwrap_or_else(|| panic!("{path}: note without postamble"));
                let (mac_sz, _) = read_note(&after[..end], NOTE_MAC_LEN, MAX_NOTE_PAYLOAD);
                assert_eq!(mac_sz, NOTE_MAC_LEN, "{path}");
                notes += 1;
                rest = &after[end + 4..];
            }
        }
    }
    assert!(notes > 100, "only {notes} notes checked");
}

/// The tiny preset with seed 1, pinned file by file. Regenerate after an intended format
/// change with `JR_BLESS=1 cargo test -p jr-bench-gen golden`, and review the diff.
#[test]
fn golden_tiny_preset() {
    let (_d, home) = gen_into(&Spec::preset(Preset::Tiny), 1);
    let actual = listing(&files(&home));
    let golden = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/tiny-seed1.txt");
    if std::env::var_os("JR_BLESS").is_some() {
        fs::write(&golden, &actual).unwrap();
    }
    let expected = fs::read_to_string(&golden).unwrap();
    assert_eq!(
        actual, expected,
        "generated output changed; see the test comment"
    );
}

/// Two files of the tiny preset pinned byte for byte, so a format change is visible in review.
#[test]
fn golden_tiny_samples() {
    let (_d, home) = gen_into(&Spec::preset(Preset::Tiny), 1);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let all = files(&home);
    let pick = |pred: &dyn Fn(&str) -> bool| {
        all.iter()
            .find(|(p, _)| pred(p))
            .map(|(p, b)| (p.clone(), String::from_utf8(b.clone()).unwrap()))
            .unwrap()
    };
    let samples = [
        ("fingerprint.xml", pick(&|p| p.starts_with("fingerprints/"))),
        (
            "pipeline-build.xml",
            pick(&|p| {
                p.ends_with("/build.xml")
                    && String::from_utf8_lossy(&all[p]).contains("<flow-build>")
            }),
        ),
        (
            "freestyle-build.xml",
            pick(&|p| {
                p.ends_with("/build.xml") && String::from_utf8_lossy(&all[p]).contains("\n<build>")
            }),
        ),
    ];
    for (name, (_, text)) in samples {
        let path = dir.join(name);
        if std::env::var_os("JR_BLESS").is_some() {
            fs::write(&path, &text).unwrap();
        }
        assert_eq!(text, fs::read_to_string(&path).unwrap(), "{name} changed");
    }
}
