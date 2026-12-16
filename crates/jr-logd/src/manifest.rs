use serde::{Deserialize, Serialize};

/// Current manifest format version. Bump it, and keep reading old versions, when the layout
/// changes.
pub const MANIFEST_FORMAT: u32 = 1;

/// Per-build index of segments. Readers trust only what the manifest lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Format version, see [`MANIFEST_FORMAT`].
    pub format: u32,
    /// Segments in order. Segment `i` starts where segment `i - 1` ends.
    pub segments: Vec<SegmentInfo>,
    /// Total number of log bytes in all segments.
    pub total_len: u64,
    /// Whether the build finished writing its log.
    pub closed: bool,
}

/// One compressed segment of the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SegmentInfo {
    /// Segment number, used in its storage key (`seg-000000.zst`).
    pub index: u32,
    /// Offset of the segment's first byte in the whole log.
    pub start: u64,
    /// Uncompressed length.
    pub raw_len: u64,
    /// Compressed length in storage.
    pub compressed_len: u64,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            format: MANIFEST_FORMAT,
            segments: Vec::new(),
            total_len: 0,
            closed: false,
        }
    }
}

impl Manifest {
    /// Segments that overlap the byte range `[start, end)`.
    pub fn overlapping(&self, start: u64, end: u64) -> impl Iterator<Item = &SegmentInfo> {
        self.segments
            .iter()
            .filter(move |s| s.start < end && s.start.saturating_add(s.raw_len) > start)
    }

    /// Checks internal consistency: contiguous segments and a matching total length.
    pub fn validate(&self) -> Result<(), String> {
        let mut expected_start = 0u64;
        for (i, s) in self.segments.iter().enumerate() {
            if u32::try_from(i).ok() != Some(s.index) {
                return Err(format!("segment at position {i} has index {}", s.index));
            }
            if s.start != expected_start {
                return Err(format!(
                    "segment {} starts at {}, expected {expected_start}",
                    s.index, s.start
                ));
            }
            expected_start = expected_start
                .checked_add(s.raw_len)
                .ok_or_else(|| "segment lengths overflow".to_owned())?;
        }
        if expected_start != self.total_len {
            return Err(format!(
                "total_len {} != sum of segments {expected_start}",
                self.total_len
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(index: u32, start: u64, raw_len: u64) -> SegmentInfo {
        SegmentInfo {
            index,
            start,
            raw_len,
            compressed_len: 1,
        }
    }

    #[test]
    fn overlapping_selects_only_needed_segments() {
        let m = Manifest {
            segments: vec![seg(0, 0, 10), seg(1, 10, 10), seg(2, 20, 10)],
            total_len: 30,
            ..Manifest::default()
        };
        let ids: Vec<u32> = m.overlapping(5, 15).map(|s| s.index).collect();
        assert_eq!(ids, [0, 1]);
        let ids: Vec<u32> = m.overlapping(10, 20).map(|s| s.index).collect();
        assert_eq!(ids, [1]);
        assert_eq!(m.overlapping(30, 40).count(), 0);
    }

    #[test]
    fn validate_detects_gaps_and_bad_totals() {
        let good = Manifest {
            segments: vec![seg(0, 0, 5), seg(1, 5, 5)],
            total_len: 10,
            ..Manifest::default()
        };
        assert!(good.validate().is_ok());
        let gap = Manifest {
            segments: vec![seg(0, 0, 5), seg(1, 6, 5)],
            total_len: 11,
            ..Manifest::default()
        };
        assert!(gap.validate().is_err());
        let total = Manifest {
            segments: vec![seg(0, 0, 5)],
            total_len: 6,
            ..Manifest::default()
        };
        assert!(total.validate().is_err());
    }

    #[test]
    fn json_roundtrip_is_stable() {
        let m = Manifest {
            segments: vec![seg(0, 0, 5)],
            total_len: 5,
            closed: true,
            ..Manifest::default()
        };
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(
            json,
            r#"{"format":1,"segments":[{"index":0,"start":0,"raw_len":5,"compressed_len":1}],"total_len":5,"closed":true}"#,
            "on-disk format changed: bump MANIFEST_FORMAT and keep reading the old one"
        );
        assert_eq!(serde_json::from_str::<Manifest>(&json).unwrap(), m);
    }
}
