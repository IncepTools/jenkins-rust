//! [`HistoryStore`]: the index on a [`BlobStore`], with a bounded in-memory cache.
//!
//! # Write order (rule R8)
//!
//! A job's head lists its non-empty chunks with bounds (numbers, timestamps) that reads use to
//! skip chunks. The invariant every write keeps, even when it stops half-way:
//!
//! 1. A head never lists a chunk whose stored content it does not bound. So bounds may be too
//!    wide (a read then loads a chunk for nothing), never too narrow (which would hide builds).
//! 2. A chunk the head does not list is never read. A chunk left behind by a crash is
//!    therefore invisible, and is overwritten from empty when its index is next used, so a
//!    deleted build can never come back.
//!
//! Hence: a new chunk is written before the head lists it; a listed chunk whose bounds grow
//! gets the wider head first; one whose bounds shrink or that empties gets the chunk (or the
//! head without it) first. Deleting a job deletes the head first.
//!
//! # Concurrency
//!
//! Writes to one job are serialised by a striped lock. The service assumes it is the only
//! writer of its storage (one `jr-history` per index); the cache depends on that.

use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use bytes::Bytes;
use jr_proto::history::v1 as pb;
use jr_storage::{BlobStore, Key, StorageError};

use crate::HistoryError;
use crate::model::{
    BuildFilter, JobName, SearchKey, check_number, check_summary, strip_to_summary,
};
use crate::record::{
    Chunk, ChunkStat, Head, ROOT, chunk_index, chunk_key, decode_chunk, decode_head, encode_chunk,
    encode_head, head_key,
};

/// Records at least this large are decoded on the blocking pool (rule R6).
const BLOCKING_DECODE_BYTES: usize = 256 * 1024;
/// Number of write-lock stripes.
const STRIPES: usize = 64;
/// Fixed per-entry cost added to a cached record's size.
const CACHE_ENTRY_OVERHEAD: usize = 128;

/// Limits and timeouts of a [`HistoryStore`]. Zero values are raised to the minimum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreOptions {
    /// Largest encoded build summary accepted by [`HistoryStore::put_build`].
    pub max_summary_bytes: usize,
    /// Timeout for each storage operation.
    pub storage_timeout: Duration,
    /// Bytes of decoded records kept in memory (estimated from their encoded size).
    pub cache_bytes: usize,
}

impl Default for StoreOptions {
    fn default() -> Self {
        Self {
            max_summary_bytes: 64 * 1024,
            storage_timeout: Duration::from_secs(30),
            cache_bytes: 64 * 1024 * 1024,
        }
    }
}

impl StoreOptions {
    fn normalised(mut self) -> Self {
        self.max_summary_bytes = self.max_summary_bytes.clamp(1, 1024 * 1024);
        self.storage_timeout = self.storage_timeout.max(Duration::from_millis(1));
        self
    }
}

/// State of one job's index ([`HistoryStore::job_state`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobState {
    /// Whether the index holds a head for the job.
    pub exists: bool,
    /// Set by [`HistoryStore::set_indexed`].
    pub indexed: bool,
    /// Builds held (see [`ChunkStat::count`]).
    pub build_count: u64,
    /// Highest build number held, 0 when none.
    pub newest_number: i32,
    /// Lowest build number held, 0 when none.
    pub oldest_number: i32,
}

/// One page of [`HistoryStore::list_builds`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListPage {
    /// Matching builds, highest number first.
    pub builds: Vec<pb::BuildSummary>,
    /// Continue below this number; 0 when nothing older is left.
    pub next_older_than: i32,
    /// Whether the job's index is complete.
    pub indexed: bool,
}

/// One page of [`HistoryStore::search_builds`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchPage {
    /// Matching builds in [`SearchKey`] order.
    pub builds: Vec<pb::BuildSummary>,
    /// Continue after this position; `None` when there are no more results.
    pub next: Option<SearchKey>,
    /// The query needed more than the scan budget; `builds` is empty.
    pub too_broad: bool,
    /// Named jobs whose index is not complete, in request order.
    pub not_indexed: Vec<String>,
}

/// The build history index. Cheap to clone; clones share the store and cache.
pub struct HistoryStore<S> {
    inner: Arc<Inner<S>>,
}

struct Inner<S> {
    store: S,
    opts: StoreOptions,
    locks: [tokio::sync::Mutex<()>; STRIPES],
    cache: Mutex<Cache>,
}

impl<S> Clone for HistoryStore<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> std::fmt::Debug for HistoryStore<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryStore")
            .field("opts", &self.inner.opts)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
enum Cached {
    /// `None`: the job has no head.
    Head(Option<Arc<Head>>),
    Chunk(Arc<Chunk>),
}

/// A bounded least-recently-used cache of decoded records.
///
/// `gens[stripe]` is bumped by every write of a job in that stripe. A read that went to
/// storage only fills the cache when the generation did not change meanwhile, so a slow read
/// can never put back a record older than a write that finished before it.
struct Cache {
    map: HashMap<Key, (Cached, usize, u64)>,
    order: BTreeMap<u64, Key>,
    bytes: usize,
    tick: u64,
    cap: usize,
    gens: [u64; STRIPES],
}

impl Cache {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: BTreeMap::new(),
            bytes: 0,
            tick: 0,
            cap,
            gens: [0; STRIPES],
        }
    }

    fn get(&mut self, key: &Key) -> Option<Cached> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let (value, _, used) = self.map.get_mut(key)?;
        let value = value.clone();
        let old = std::mem::replace(used, tick);
        self.order.remove(&old);
        self.order.insert(tick, key.clone());
        Some(value)
    }

    fn remove(&mut self, key: &Key) {
        if let Some((_, size, used)) = self.map.remove(key) {
            self.order.remove(&used);
            self.bytes = self.bytes.saturating_sub(size);
        }
    }

    fn insert(&mut self, key: Key, value: Cached, size: usize) {
        self.remove(&key);
        let size = size.saturating_add(CACHE_ENTRY_OVERHEAD);
        if size > self.cap {
            return;
        }
        self.tick = self.tick.wrapping_add(1);
        self.order.insert(self.tick, key.clone());
        self.map.insert(key, (value, size, self.tick));
        self.bytes = self.bytes.saturating_add(size);
        while self.bytes > self.cap {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some((_, s, _)) = self.map.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(s);
            }
        }
    }

    fn generation(&self, stripe: usize) -> u64 {
        self.gens.get(stripe).copied().unwrap_or(0)
    }

    fn bump(&mut self, stripe: usize) {
        if let Some(g) = self.gens.get_mut(stripe) {
            *g = g.wrapping_add(1);
        }
    }
}

fn stripe_of(job: &JobName) -> usize {
    // FNV-1a: cheap, stable, good enough to spread names over the stripes.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in job.as_str().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    usize::try_from(h % STRIPES as u64).unwrap_or(0)
}

impl<S: BlobStore> HistoryStore<S> {
    /// Wraps `store`.
    pub fn new(store: S, opts: StoreOptions) -> Self {
        let opts = opts.normalised();
        Self {
            inner: Arc::new(Inner {
                store,
                cache: Mutex::new(Cache::new(opts.cache_bytes)),
                opts,
                locks: std::array::from_fn(|_| tokio::sync::Mutex::new(())),
            }),
        }
    }

    /// The effective (normalised) options.
    pub fn options(&self) -> &StoreOptions {
        &self.inner.opts
    }

    /// Checks that storage answers (for health and `IsReady`).
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts.
    pub async fn check(&self) -> Result<(), HistoryError> {
        let key = Key::new(format!("{ROOT}/probe"))?;
        self.timed("get", self.inner.store.get(&key))
            .await
            .map(drop)
    }

    // ---- writes ----

    /// Stores `build` (see `PutBuild` in the proto). Returns whether it was applied.
    ///
    /// # Errors
    ///
    /// Validation errors ([`HistoryError::Invalid`], [`HistoryError::TooLarge`]), storage
    /// errors and timeouts, and corrupt records.
    pub async fn put_build(&self, mut build: pb::BuildSummary) -> Result<bool, HistoryError> {
        let job = check_summary(&build, self.inner.opts.max_summary_bytes)?;
        let stripe = stripe_of(&job);
        let _guard = self.lock(stripe).await;
        let head = self.head(&job).await?;
        let index = chunk_index(build.number);
        let mut chunk = self.listed_chunk(&job, head.as_deref(), index).await?;
        build.job.clear();
        let pos = chunk
            .builds
            .binary_search_by_key(&build.number, |b| b.number);
        if let Ok(i) = pos {
            if let Some(old) = chunk.builds.get(i) {
                let regresses = build.building && !old.building;
                let stale = build.revision != 0 && build.revision < old.revision;
                if regresses || stale {
                    return Ok(false);
                }
            }
        }
        match pos {
            Ok(i) => {
                if let Some(slot) = chunk.builds.get_mut(i) {
                    *slot = build;
                }
            }
            Err(i) => chunk.builds.insert(i, build),
        }
        let mut new_head = head.as_deref().cloned().unwrap_or_else(|| Head::new(&job));
        let Some(exact) = ChunkStat::of(index, &chunk.builds) else {
            return Err(HistoryError::Internal("chunk is empty after insert".into()));
        };
        match head.as_deref().and_then(|h| h.chunk(index)).cloned() {
            None => {
                // New chunk: content first, then list it.
                new_head.set_chunk(index, Some(exact));
                self.write_chunk(stripe, &job, &chunk).await?;
                self.write_head(stripe, &job, &new_head).await?;
            }
            Some(old) if old == exact => {
                // Same bounds and count (an edited description, a finished build that kept
                // its timestamp): the head stays as it is.
                self.write_chunk(stripe, &job, &chunk).await?;
            }
            Some(old) => {
                if exact.covers(&old) {
                    // Bounds grow (or only the count changes): wider head first, then content.
                    new_head.set_chunk(index, Some(exact));
                    self.write_head(stripe, &job, &new_head).await?;
                    self.write_chunk(stripe, &job, &chunk).await?;
                } else {
                    // Some bound shrinks (a replaced timestamp): content first; the old head
                    // bounds stay a superset until the head is written.
                    let union = old.union(&exact);
                    if !old.covers(&union) {
                        new_head.set_chunk(index, Some(union));
                        self.write_head(stripe, &job, &new_head).await?;
                    }
                    self.write_chunk(stripe, &job, &chunk).await?;
                    new_head.set_chunk(index, Some(exact));
                    self.write_head(stripe, &job, &new_head).await?;
                }
            }
        }
        Ok(true)
    }

    /// Removes one build. Removing a missing build is not an error.
    ///
    /// # Errors
    ///
    /// Validation, storage and corrupt-record errors.
    pub async fn delete_build(&self, job: &str, number: i32) -> Result<(), HistoryError> {
        let job = JobName::parse(job)?;
        check_number(number)?;
        let stripe = stripe_of(&job);
        let _guard = self.lock(stripe).await;
        let Some(head) = self.head(&job).await? else {
            return Ok(());
        };
        let index = chunk_index(number);
        if head.chunk(index).is_none() {
            return Ok(());
        }
        let mut chunk = self.listed_chunk(&job, Some(&head), index).await?;
        let Ok(i) = chunk.builds.binary_search_by_key(&number, |b| b.number) else {
            return Ok(());
        };
        chunk.builds.remove(i);
        let mut new_head = (*head).clone();
        if let Some(stat) = ChunkStat::of(index, &chunk.builds) {
            // Bounds shrink: content first.
            new_head.set_chunk(index, Some(stat));
            self.write_chunk(stripe, &job, &chunk).await?;
            self.write_head(stripe, &job, &new_head).await?;
        } else {
            // Unlist first; the chunk blob is then invisible and only tidied up.
            new_head.set_chunk(index, None);
            self.write_head(stripe, &job, &new_head).await?;
            self.delete_blob(stripe, &chunk_key(&job, index)?, false)
                .await?;
        }
        Ok(())
    }

    /// Removes a job and all its builds. Missing is not an error.
    ///
    /// # Errors
    ///
    /// Validation, storage and corrupt-record errors.
    pub async fn delete_job(&self, job: &str) -> Result<(), HistoryError> {
        let job = JobName::parse(job)?;
        let stripe = stripe_of(&job);
        let _guard = self.lock(stripe).await;
        self.delete_job_locked(stripe, &job).await
    }

    async fn delete_job_locked(&self, stripe: usize, job: &JobName) -> Result<(), HistoryError> {
        let Some(head) = self.head(job).await? else {
            return Ok(());
        };
        // Head first: everything under it becomes invisible at once.
        self.delete_blob(stripe, &head_key(job)?, true).await?;
        for stat in &head.chunks {
            self.delete_blob(stripe, &chunk_key(job, stat.index)?, false)
                .await?;
        }
        Ok(())
    }

    /// Moves every build of `old` to `new`.
    ///
    /// # Errors
    ///
    /// [`HistoryError::Conflict`] when `new` already has builds; validation, storage and
    /// corrupt-record errors. Retrying after a failure is safe.
    pub async fn rename_job(&self, old: &str, new: &str) -> Result<(), HistoryError> {
        let old = JobName::parse(old)?;
        let new = JobName::parse(new)?;
        if old == new {
            return Ok(());
        }
        let (so, sn) = (stripe_of(&old), stripe_of(&new));
        let (first, second) = (so.min(sn), so.max(sn));
        let _g1 = self.lock(first).await;
        let _g2 = if second == first {
            None
        } else {
            Some(self.lock(second).await)
        };
        let Some(head) = self.head(&old).await? else {
            return Ok(());
        };
        if let Some(target) = self.head(&new).await? {
            if target.chunks == head.chunks && target.indexed == head.indexed {
                // An earlier attempt copied everything and stopped before removing the old
                // job: finish it.
                return self.delete_job_locked(so, &old).await;
            }
            if !target.chunks.is_empty() {
                return Err(HistoryError::Conflict(format!(
                    "job {:?} already has builds in the index",
                    new.as_str()
                )));
            }
        }
        // Copy chunks, then the head that makes them visible, then remove the old job.
        for stat in &head.chunks {
            let mut chunk = self.listed_chunk(&old, Some(&head), stat.index).await?;
            chunk.job = new.as_str().to_owned();
            self.write_chunk(sn, &new, &chunk).await?;
        }
        let mut new_head = (*head).clone();
        new_head.job = new.as_str().to_owned();
        self.write_head(sn, &new, &new_head).await?;
        self.delete_job_locked(so, &old).await
    }

    /// Records whether a job's index is complete. Creates an empty head when needed.
    ///
    /// # Errors
    ///
    /// Validation, storage and corrupt-record errors.
    pub async fn set_indexed(&self, job: &str, indexed: bool) -> Result<(), HistoryError> {
        let job = JobName::parse(job)?;
        let stripe = stripe_of(&job);
        let _guard = self.lock(stripe).await;
        let existing = self.head(&job).await?;
        if existing.as_ref().is_some_and(|h| h.indexed == indexed) {
            return Ok(());
        }
        let mut head = existing
            .as_deref()
            .cloned()
            .unwrap_or_else(|| Head::new(&job));
        head.indexed = indexed;
        self.write_head(stripe, &job, &head).await
    }

    // ---- reads ----

    /// State of one job's index.
    ///
    /// # Errors
    ///
    /// Validation, storage and corrupt-record errors.
    pub async fn job_state(&self, job: &str) -> Result<JobState, HistoryError> {
        let job = JobName::parse(job)?;
        let Some(head) = self.head(&job).await? else {
            return Ok(JobState::default());
        };
        Ok(JobState {
            exists: true,
            indexed: head.indexed,
            build_count: head.chunks.iter().map(|c| u64::from(c.count)).sum(),
            newest_number: head.chunks.last().map_or(0, |c| c.max_number),
            oldest_number: head.chunks.first().map_or(0, |c| c.min_number),
        })
    }

    /// One build, or `None`.
    ///
    /// # Errors
    ///
    /// Validation, storage and corrupt-record errors.
    pub async fn get_build(
        &self,
        job: &str,
        number: i32,
    ) -> Result<Option<pb::BuildSummary>, HistoryError> {
        let job = JobName::parse(job)?;
        check_number(number)?;
        let Some(head) = self.head(&job).await? else {
            return Ok(None);
        };
        let index = chunk_index(number);
        if head.chunk(index).is_none() {
            return Ok(None);
        }
        let chunk = self.listed_chunk(&job, Some(&head), index).await?;
        Ok(chunk
            .builds
            .binary_search_by_key(&number, |b| b.number)
            .ok()
            .and_then(|i| chunk.builds.get(i))
            .map(|b| with_job(b, &job)))
    }

    /// Builds of `job` below `older_than` (0: from the newest) that match `filter`, highest
    /// number first, at most `limit`, looking at no more than `scan_budget` builds.
    ///
    /// # Errors
    ///
    /// Validation, storage and corrupt-record errors.
    pub async fn list_builds(
        &self,
        job: &str,
        filter: &BuildFilter,
        older_than: i32,
        limit: usize,
        scan_budget: usize,
        summaries_only: bool,
    ) -> Result<ListPage, HistoryError> {
        let job = JobName::parse(job)?;
        if older_than < 0 {
            return Err(HistoryError::Invalid("older_than is negative".into()));
        }
        let limit = limit.max(1);
        let mut scanned = 0usize;
        let mut page = ListPage::default();
        let Some(head) = self.head(&job).await? else {
            return Ok(page);
        };
        page.indexed = head.indexed;
        let below = |n: i32| older_than == 0 || n < older_than;
        for stat in head.chunks.iter().rev() {
            if !below(stat.min_number)
                || !filter.overlaps_time_range(stat.min_timestamp, stat.max_timestamp)
            {
                continue;
            }
            let chunk = self.listed_chunk(&job, Some(&head), stat.index).await?;
            for b in chunk.builds.iter().rev() {
                if !below(b.number) {
                    continue;
                }
                if scanned >= scan_budget.max(1) {
                    // Budget spent: continue below the last build looked at.
                    page.next_older_than = b.number.saturating_add(1);
                    return Ok(page);
                }
                scanned += 1;
                if filter.matches(b) {
                    let mut out = with_job(b, &job);
                    if summaries_only {
                        strip_to_summary(&mut out);
                    }
                    page.builds.push(out);
                    if page.builds.len() >= limit {
                        page.next_older_than = if b.number > 1 { b.number } else { 0 };
                        return Ok(page);
                    }
                }
            }
        }
        Ok(page)
    }

    /// Builds of `jobs` that match `filter`, in [`SearchKey`] order, after `after`, at most
    /// `limit`. Refuses (`too_broad`) instead of answering from part of the data when more
    /// than `scan_budget` builds would have to be looked at.
    ///
    /// # Errors
    ///
    /// Validation, storage and corrupt-record errors.
    pub async fn search_builds(
        &self,
        jobs: &[JobName],
        filter: &BuildFilter,
        after: Option<&SearchKey>,
        limit: usize,
        scan_budget: usize,
        summaries_only: bool,
    ) -> Result<SearchPage, HistoryError> {
        let limit = limit.max(1);
        let mut page = SearchPage::default();
        let mut scanned = 0usize;
        // Max-heap on SearchKey: its top is the worst of the best `limit + 1` so far.
        let mut best: BinaryHeap<Ranked> = BinaryHeap::new();
        for job in jobs {
            let Some(head) = self.head(job).await? else {
                page.not_indexed.push(job.as_str().to_owned());
                continue;
            };
            if !head.indexed {
                page.not_indexed.push(job.as_str().to_owned());
            }
            for stat in head.chunks.iter().rev() {
                if !filter.overlaps_time_range(stat.min_timestamp, stat.max_timestamp) {
                    continue;
                }
                if let Some(a) = after {
                    // Every build in the chunk is newer than the cursor: all already returned.
                    if stat.min_timestamp > a.timestamp_millis {
                        continue;
                    }
                }
                if best.len() > limit {
                    if let Some(worst) = best.peek() {
                        // Every build in the chunk is older than the worst kept one.
                        if stat.max_timestamp < worst.key.timestamp_millis {
                            continue;
                        }
                    }
                }
                let chunk = self.listed_chunk(job, Some(&head), stat.index).await?;
                scanned = scanned.saturating_add(chunk.builds.len());
                if scanned > scan_budget.max(1) {
                    return Ok(SearchPage {
                        too_broad: true,
                        not_indexed: page.not_indexed,
                        ..SearchPage::default()
                    });
                }
                for b in &chunk.builds {
                    let key = SearchKey {
                        timestamp_millis: b.timestamp_millis,
                        job: job.as_str().to_owned(),
                        number: b.number,
                    };
                    if after.is_some_and(|a| key <= *a) || !filter.matches(b) {
                        continue;
                    }
                    if best.len() > limit {
                        if best.peek().is_some_and(|w| key >= w.key) {
                            continue;
                        }
                        best.pop();
                    }
                    best.push(Ranked {
                        key,
                        build: with_job(b, job),
                    });
                }
            }
        }
        let mut ranked = best.into_sorted_vec();
        let more = ranked.len() > limit;
        ranked.truncate(limit);
        if more {
            page.next = ranked.last().map(|r| r.key.clone());
        }
        page.builds = ranked
            .into_iter()
            .map(|mut r| {
                if summaries_only {
                    strip_to_summary(&mut r.build);
                }
                r.build
            })
            .collect();
        Ok(page)
    }

    // ---- storage and cache ----

    async fn lock(&self, stripe: usize) -> tokio::sync::MutexGuard<'_, ()> {
        #[allow(
            clippy::indexing_slicing,
            reason = "the index is reduced modulo the length"
        )]
        self.inner.locks[stripe % STRIPES].lock().await
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        // A panic while holding the lock cannot leave the cache inconsistent in a way that
        // matters (at worst a stale size count), so poisoning is ignored.
        self.inner
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn timed<T>(
        &self,
        op: &'static str,
        fut: impl Future<Output = Result<T, StorageError>>,
    ) -> Result<T, HistoryError> {
        let after = self.inner.opts.storage_timeout;
        match tokio::time::timeout(after, fut).await {
            Ok(result) => Ok(result?),
            Err(_) => Err(HistoryError::Timeout { op, after }),
        }
    }

    /// The job's head, from the cache or storage.
    async fn head(&self, job: &JobName) -> Result<Option<Arc<Head>>, HistoryError> {
        let key = head_key(job)?;
        let stripe = stripe_of(job);
        let generation = {
            let mut cache = self.cache();
            if let Some(Cached::Head(h)) = cache.get(&key) {
                return Ok(h);
            }
            cache.generation(stripe)
        };
        let data = self.timed("get", self.inner.store.get(&key)).await?;
        let size = data.as_ref().map_or(0, Bytes::len);
        let head = match data {
            None => None,
            Some(bytes) => {
                let (k, j) = (key.clone(), job.clone());
                Some(Arc::new(
                    decode(bytes, move |b| decode_head(&k, &j, b)).await?,
                ))
            }
        };
        let mut cache = self.cache();
        if cache.generation(stripe) == generation {
            cache.insert(key, Cached::Head(head.clone()), size);
        }
        Ok(head)
    }

    /// Chunk `index` of `job` if `head` lists it, else a new empty chunk (rule 2 above).
    async fn listed_chunk(
        &self,
        job: &JobName,
        head: Option<&Head>,
        index: u32,
    ) -> Result<Chunk, HistoryError> {
        if head.and_then(|h| h.chunk(index)).is_none() {
            return Ok(Chunk::new(job, index));
        }
        let key = chunk_key(job, index)?;
        let stripe = stripe_of(job);
        let generation = {
            let mut cache = self.cache();
            if let Some(Cached::Chunk(c)) = cache.get(&key) {
                return Ok((*c).clone());
            }
            cache.generation(stripe)
        };
        let Some(bytes) = self.timed("get", self.inner.store.get(&key)).await? else {
            // Listed but missing (a write that never landed): nothing to show.
            return Ok(Chunk::new(job, index));
        };
        let size = bytes.len();
        let (k, j) = (key.clone(), job.clone());
        let chunk = Arc::new(decode(bytes, move |b| decode_chunk(&k, &j, index, b)).await?);
        let mut cache = self.cache();
        if cache.generation(stripe) == generation {
            cache.insert(key, Cached::Chunk(Arc::clone(&chunk)), size);
        }
        Ok((*chunk).clone())
    }

    async fn write_head(
        &self,
        stripe: usize,
        job: &JobName,
        head: &Head,
    ) -> Result<(), HistoryError> {
        let key = head_key(job)?;
        let data = encode_head(head);
        let size = data.len();
        let value = Cached::Head(Some(Arc::new(head.clone())));
        self.write(stripe, key, data, value, size).await
    }

    async fn write_chunk(
        &self,
        stripe: usize,
        job: &JobName,
        chunk: &Chunk,
    ) -> Result<(), HistoryError> {
        let key = chunk_key(job, chunk.index)?;
        let data = encode_chunk(chunk);
        let size = data.len();
        let value = Cached::Chunk(Arc::new(chunk.clone()));
        self.write(stripe, key, data, value, size).await
    }

    async fn write(
        &self,
        stripe: usize,
        key: Key,
        data: Bytes,
        value: Cached,
        size: usize,
    ) -> Result<(), HistoryError> {
        let result = self.timed("put", self.inner.store.put(&key, data)).await;
        let mut cache = self.cache();
        cache.bump(stripe);
        match result {
            Ok(()) => {
                cache.insert(key, value, size);
                Ok(())
            }
            Err(e) => {
                // The write may or may not have landed: read it again next time.
                cache.remove(&key);
                Err(e)
            }
        }
    }

    async fn delete_blob(&self, stripe: usize, key: &Key, head: bool) -> Result<(), HistoryError> {
        let result = self.timed("delete", self.inner.store.delete(key)).await;
        let mut cache = self.cache();
        cache.bump(stripe);
        cache.remove(key);
        if head && result.is_ok() {
            cache.insert(key.clone(), Cached::Head(None), 0);
        }
        result
    }
}

/// Decodes on the blocking pool when the record is large (rule R6).
async fn decode<T: Send + 'static>(
    bytes: Bytes,
    f: impl FnOnce(&[u8]) -> Result<T, HistoryError> + Send + 'static,
) -> Result<T, HistoryError> {
    if bytes.len() < BLOCKING_DECODE_BYTES {
        return f(&bytes);
    }
    tokio::task::spawn_blocking(move || f(&bytes))
        .await
        .map_err(|e| HistoryError::Internal(format!("decode task: {e}")))?
}

fn with_job(build: &pb::BuildSummary, job: &JobName) -> pb::BuildSummary {
    let mut out = build.clone();
    job.as_str().clone_into(&mut out.job);
    out
}

/// A result candidate ordered by [`SearchKey`], for the bounded heap.
struct Ranked {
    key: SearchKey,
    build: pb::BuildSummary,
}

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Ranked {}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key.cmp(&other.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_evicts_least_recently_used_within_its_budget() {
        let mut cache = Cache::new(3 * (100 + CACHE_ENTRY_OVERHEAD));
        let key = |i: u32| Key::new(format!("k/{i}")).unwrap();
        for i in 0..3 {
            cache.insert(key(i), Cached::Head(None), 100);
        }
        assert!(cache.get(&key(0)).is_some()); // 0 is now the most recent
        cache.insert(key(3), Cached::Head(None), 100);
        assert!(
            cache.get(&key(1)).is_none(),
            "least recently used is evicted"
        );
        assert!(cache.get(&key(0)).is_some());
        assert!(cache.bytes <= cache.cap);
        cache.insert(key(9), Cached::Head(None), 10 * cache.cap);
        assert!(
            cache.get(&key(9)).is_none(),
            "an entry above the budget is not kept"
        );
    }

    #[test]
    fn stripes_are_in_range() {
        for name in ["a", "folder/job", "ü", &"x".repeat(1000)] {
            assert!(stripe_of(&JobName::parse(name).unwrap()) < STRIPES);
        }
    }
}
