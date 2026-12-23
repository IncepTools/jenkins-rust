//! Stored forms of the index: one head and some chunks per job, as versioned protobuf records.
//!
//! ```text
//! hist/v1/<hh>/<sha256(job)>/head          StoredHead  (job name, indexed flag, chunk stats)
//! hist/v1/<hh>/<sha256(job)>/c/<index>     StoredChunk (builds index*128+1 ..= index*128+128)
//! ```
//!
//! `<hh>` is the first two hex digits of the digest and `<index>` is eight lowercase hex digits.
//! Builds are kept in number order inside a chunk; the job name is stored once, in the head and
//! in each chunk (so a chunk is checked against its key), and left out of the stored builds.
//! A record with a newer `format_version` is refused rather than guessed at (rule R9). The
//! encoded bytes are pinned by tests.

use bytes::Bytes;
use jr_proto::history::v1 as pb;
use jr_storage::Key;
use prost::Message as _;

use crate::HistoryError;
use crate::model::JobName;

/// Format version written by this build.
pub const RECORD_FORMAT: u32 = 1;

/// Builds per chunk. Part of the storage layout: changing it needs a format bump.
pub const CHUNK_BUILDS: i32 = 128;

/// Root of every key the service writes.
pub(crate) const ROOT: &str = "hist/v1";

/// Statistics of one chunk, kept in the head so reads can skip chunks without loading them.
///
/// The bounds are always a superset of the chunk's content (writes are ordered to keep it so;
/// see `HistoryStore`), so skipping on them never hides a build. `count` can be off after a
/// crash and is reported, never used to decide anything.
#[derive(Clone, PartialEq, Eq, prost::Message)]
pub(crate) struct ChunkStat {
    /// Chunk index: `(number - 1) / CHUNK_BUILDS`.
    #[prost(uint32, tag = "1")]
    pub index: u32,
    /// Builds in the chunk.
    #[prost(uint32, tag = "2")]
    pub count: u32,
    /// Lowest and highest build number.
    #[prost(int32, tag = "3")]
    pub min_number: i32,
    /// See `min_number`.
    #[prost(int32, tag = "4")]
    pub max_number: i32,
    /// Lowest and highest `timestamp_millis`.
    #[prost(int64, tag = "5")]
    pub min_timestamp: i64,
    /// See `min_timestamp`.
    #[prost(int64, tag = "6")]
    pub max_timestamp: i64,
}

impl ChunkStat {
    /// Statistics of `builds` (non-empty, sorted by number).
    pub(crate) fn of(index: u32, builds: &[pb::BuildSummary]) -> Option<Self> {
        let first = builds.first()?;
        let last = builds.last()?;
        let (mut lo, mut hi) = (i64::MAX, i64::MIN);
        for b in builds {
            lo = lo.min(b.timestamp_millis);
            hi = hi.max(b.timestamp_millis);
        }
        Some(Self {
            index,
            count: u32::try_from(builds.len()).unwrap_or(u32::MAX),
            min_number: first.number,
            max_number: last.number,
            min_timestamp: lo,
            max_timestamp: hi,
        })
    }

    /// Whether every bound of `self` contains the bounds of `other`.
    pub(crate) fn covers(&self, other: &Self) -> bool {
        self.min_number <= other.min_number
            && self.max_number >= other.max_number
            && self.min_timestamp <= other.min_timestamp
            && self.max_timestamp >= other.max_timestamp
    }

    /// The smallest bounds covering both.
    pub(crate) fn union(&self, other: &Self) -> Self {
        Self {
            index: self.index,
            count: other.count,
            min_number: self.min_number.min(other.min_number),
            max_number: self.max_number.max(other.max_number),
            min_timestamp: self.min_timestamp.min(other.min_timestamp),
            max_timestamp: self.max_timestamp.max(other.max_timestamp),
        }
    }
}

/// The head of a job's index. Field numbers are part of the on-disk format.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct Head {
    /// [`RECORD_FORMAT`] at the time of writing.
    #[prost(uint32, tag = "1")]
    pub format_version: u32,
    /// The job's full name, byte for byte.
    #[prost(string, tag = "2")]
    pub job: String,
    /// Set by `SetJobIndexed`.
    #[prost(bool, tag = "3")]
    pub indexed: bool,
    /// Non-empty chunks, by ascending index.
    #[prost(message, repeated, tag = "4")]
    pub chunks: Vec<ChunkStat>,
}

impl Head {
    /// An empty head for `job`.
    pub(crate) fn new(job: &JobName) -> Self {
        Self {
            format_version: RECORD_FORMAT,
            job: job.as_str().to_owned(),
            indexed: false,
            chunks: Vec::new(),
        }
    }

    /// The stats of chunk `index`, if listed.
    pub(crate) fn chunk(&self, index: u32) -> Option<&ChunkStat> {
        self.chunks
            .binary_search_by_key(&index, |c| c.index)
            .ok()
            .and_then(|i| self.chunks.get(i))
    }

    /// Lists or replaces the stats of a chunk, or drops it with `None`.
    pub(crate) fn set_chunk(&mut self, index: u32, stat: Option<ChunkStat>) {
        match (self.chunks.binary_search_by_key(&index, |c| c.index), stat) {
            (Ok(i), Some(s)) => {
                if let Some(slot) = self.chunks.get_mut(i) {
                    *slot = s;
                }
            }
            (Ok(i), None) => {
                self.chunks.remove(i);
            }
            (Err(i), Some(s)) => self.chunks.insert(i, s),
            (Err(_), None) => {}
        }
    }
}

/// One chunk of a job's builds. Field numbers are part of the on-disk format.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct Chunk {
    /// [`RECORD_FORMAT`] at the time of writing.
    #[prost(uint32, tag = "1")]
    pub format_version: u32,
    /// The job's full name; must match the head.
    #[prost(string, tag = "2")]
    pub job: String,
    /// Chunk index; must match the key.
    #[prost(uint32, tag = "3")]
    pub index: u32,
    /// Builds in ascending number order, stored with an empty `job`.
    #[prost(message, repeated, tag = "4")]
    pub builds: Vec<pb::BuildSummary>,
}

impl Chunk {
    /// An empty chunk.
    pub(crate) fn new(job: &JobName, index: u32) -> Self {
        Self {
            format_version: RECORD_FORMAT,
            job: job.as_str().to_owned(),
            index,
            builds: Vec::new(),
        }
    }
}

/// Chunk index of a build number (numbers start at 1).
pub fn chunk_index(number: i32) -> u32 {
    u32::try_from((number.max(1) - 1) / CHUNK_BUILDS).unwrap_or(0)
}

/// Directory of a job: `hist/v1/<hh>/<digest>`.
pub(crate) fn job_dir(job: &JobName) -> Result<Key, HistoryError> {
    let digest = job.digest_hex();
    let shard = digest.get(..2).unwrap_or("00");
    Ok(Key::new(format!("{ROOT}/{shard}/{digest}"))?)
}

/// Key of a job's head.
pub(crate) fn head_key(job: &JobName) -> Result<Key, HistoryError> {
    Ok(job_dir(job)?.join("head")?)
}

/// Key of one chunk of a job.
pub(crate) fn chunk_key(job: &JobName, index: u32) -> Result<Key, HistoryError> {
    Ok(job_dir(job)?.join(&format!("c/{index:08x}"))?)
}

pub(crate) fn encode_head(head: &Head) -> Bytes {
    let mut head = head.clone();
    head.format_version = RECORD_FORMAT;
    head.encode_to_vec().into()
}

pub(crate) fn encode_chunk(chunk: &Chunk) -> Bytes {
    let mut chunk = chunk.clone();
    chunk.format_version = RECORD_FORMAT;
    chunk.encode_to_vec().into()
}

fn check_format(key: &Key, version: u32) -> Result<(), HistoryError> {
    match version {
        RECORD_FORMAT => Ok(()),
        0 => Err(HistoryError::Corrupt {
            key: key.to_string(),
            reason: "format version is missing".into(),
        }),
        version => Err(HistoryError::UnsupportedFormat {
            key: key.to_string(),
            version,
        }),
    }
}

/// Decodes the head stored under `key`, which must belong to `job`.
pub(crate) fn decode_head(key: &Key, job: &JobName, data: &[u8]) -> Result<Head, HistoryError> {
    let corrupt = |reason: String| HistoryError::Corrupt {
        key: key.to_string(),
        reason,
    };
    let head = Head::decode(data).map_err(|e| corrupt(e.to_string()))?;
    check_format(key, head.format_version)?;
    if head.job != job.as_str() {
        // Two names with the same SHA-256, or a record copied by hand.
        return Err(corrupt(format!("head belongs to job {:?}", head.job)));
    }
    if !head
        .chunks
        .windows(2)
        .all(|w| matches!(w, [a, b] if a.index < b.index))
    {
        return Err(corrupt("chunk list is not in ascending order".into()));
    }
    Ok(head)
}

/// Decodes the chunk stored under `key`, which must be chunk `index` of `job`.
pub(crate) fn decode_chunk(
    key: &Key,
    job: &JobName,
    index: u32,
    data: &[u8],
) -> Result<Chunk, HistoryError> {
    let corrupt = |reason: String| HistoryError::Corrupt {
        key: key.to_string(),
        reason,
    };
    let chunk = Chunk::decode(data).map_err(|e| corrupt(e.to_string()))?;
    check_format(key, chunk.format_version)?;
    if chunk.job != job.as_str() || chunk.index != index {
        return Err(corrupt(format!(
            "chunk belongs to job {:?}, index {}",
            chunk.job, chunk.index
        )));
    }
    let in_order = chunk
        .builds
        .windows(2)
        .all(|w| matches!(w, [a, b] if a.number < b.number));
    if !in_order
        || chunk
            .builds
            .iter()
            .any(|b| chunk_index(b.number) != index || b.number < 1)
    {
        return Err(corrupt(
            "builds are out of order or in the wrong chunk".into(),
        ));
    }
    Ok(chunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> JobName {
        JobName::parse("f/j").unwrap()
    }

    #[test]
    fn chunk_indexes() {
        assert_eq!(chunk_index(1), 0);
        assert_eq!(chunk_index(128), 0);
        assert_eq!(chunk_index(129), 1);
        assert_eq!(chunk_index(i32::MAX), 16_777_215);
    }

    /// Pins the key layout (R9).
    #[test]
    fn keys_are_pinned() {
        let j = JobName::parse("abc").unwrap();
        assert_eq!(
            head_key(&j).unwrap().as_str(),
            "hist/v1/ba/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad/head"
        );
        assert_eq!(
            chunk_key(&j, 26).unwrap().as_str(),
            "hist/v1/ba/ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad/c/0000001a"
        );
    }

    /// Pins the encoded head and chunk (R9). Changing these bytes needs a format bump.
    #[test]
    fn encoded_forms_are_pinned() {
        let mut head = Head::new(&job());
        head.indexed = true;
        head.chunks.push(ChunkStat {
            index: 1,
            count: 2,
            min_number: 129,
            max_number: 130,
            min_timestamp: 5,
            max_timestamp: 6,
        });
        assert_eq!(
            encode_head(&head).as_ref(),
            [
                8, 1, 18, 3, b'f', b'/', b'j', 24, 1, 34, 14, 8, 1, 16, 2, 24, 129, 1, 32, 130, 1,
                40, 5, 48, 6
            ]
        );
        let mut chunk = Chunk::new(&job(), 0);
        chunk.builds.push(pb::BuildSummary {
            number: 1,
            result: "SUCCESS".into(),
            ..pb::BuildSummary::default()
        });
        assert_eq!(
            encode_chunk(&chunk).as_ref(),
            [
                8, 1, 18, 3, b'f', b'/', b'j', 34, 11, 16, 1, 66, 7, b'S', b'U', b'C', b'C', b'E',
                b'S', b'S'
            ]
        );
        let key = head_key(&job()).unwrap();
        assert_eq!(
            decode_head(&key, &job(), &encode_head(&head)).unwrap(),
            head
        );
    }

    #[test]
    fn decoding_refuses_foreign_and_future_records() {
        let key = head_key(&job()).unwrap();
        let other = JobName::parse("other").unwrap();
        let data = encode_head(&Head::new(&other));
        assert!(matches!(
            decode_head(&key, &job(), &data),
            Err(HistoryError::Corrupt { .. })
        ));
        let mut future = Head::new(&job());
        future.format_version = 2;
        assert!(matches!(
            decode_head(&key, &job(), &future.encode_to_vec()),
            Err(HistoryError::UnsupportedFormat { version: 2, .. })
        ));
        assert!(matches!(
            decode_head(&key, &job(), b"\xff\xff"),
            Err(HistoryError::Corrupt { .. })
        ));
        let mut chunk = Chunk::new(&job(), 0);
        chunk.builds.push(pb::BuildSummary {
            number: 200,
            ..pb::BuildSummary::default()
        });
        let ck = chunk_key(&job(), 0).unwrap();
        assert!(matches!(
            decode_chunk(&ck, &job(), 0, &encode_chunk(&chunk)),
            Err(HistoryError::Corrupt { .. })
        ));
    }

    #[test]
    fn head_chunk_list_stays_sorted() {
        let mut head = Head::new(&job());
        let stat = |index| ChunkStat {
            index,
            count: 1,
            ..ChunkStat::default()
        };
        head.set_chunk(3, Some(stat(3)));
        head.set_chunk(1, Some(stat(1)));
        head.set_chunk(2, Some(stat(2)));
        head.set_chunk(2, None);
        head.set_chunk(9, None);
        let indexes: Vec<u32> = head.chunks.iter().map(|c| c.index).collect();
        assert_eq!(indexes, [1, 3]);
        assert!(head.chunk(3).is_some());
        assert!(head.chunk(2).is_none());
    }
}
