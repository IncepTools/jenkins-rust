//! [`EventQueue`]: the durable, bounded queue of accepted webhooks.
//!
//! Each event is one versioned record (see [`crate::RECORD_FORMAT`]) in a
//! [`jr_storage::BlobStore`]:
//!
//! ```text
//! events/q/<sequence, 20 decimal digits>
//! ```
//!
//! An index of the queued events (sizes, coalescing keys, delivery state; never payloads) is
//! kept in memory and rebuilt from storage on start. Rules:
//!
//! - **Write first, then index (R8).** An event is visible to the subscriber only after its
//!   record is stored. A webhook is answered `202 Accepted` only after that.
//! - **Order.** Events are delivered in sequence order. Delivery stops at the first event whose
//!   record is still being written, so a slow write never lets a later event overtake it.
//! - **At least once.** An event stays queued until acknowledged. Events sent but not
//!   acknowledged are sent again when the subscriber changes or the service restarts.
//! - **Bounded (R4).** At most `max_events` events and `max_bytes` payload and kept header
//!   bytes; beyond that [`EventQueue::push`] fails with [`EventsError::QueueFull`] and nothing is stored.
//! - **De-duplication.** A delivery id seen within `dedupe_window` is answered as a duplicate
//!   and not stored again (providers resend a delivery when they did not get an answer in time).
//!   The set of seen ids lives in memory only and is bounded by `max_dedupe_entries`.
//! - **Coalescing (off by default).** With `coalesce_window` set, a push that updates the same
//!   repository and ref as a queued push received within the window replaces that push's
//!   record in place: one event with the latest head, `coalesced` counting the merged ones.
//!   Only plain ref updates are merged (never ref creation or deletion), and only into events
//!   that were never sent, so an acknowledgement can never remove a newer payload.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use jr_proto::events::v1 as pb;
use jr_storage::{BlobStore, Key, StorageError};
use tokio::sync::{Notify, watch};

use crate::record::{decode_record, encode_record};
use crate::{EventsError, Normalized, Provider, RefChange};

/// Storage prefix of the queue.
const ROOT: &str = "events";
/// Width of the zero-padded sequence in keys, so key order is sequence order.
const SEQ_DIGITS: usize = 20;

/// Gauge: events in the queue.
pub const METRIC_QUEUE_EVENTS: &str = "jr_events_queue_events";
/// Gauge: payload and kept header bytes in the queue.
pub const METRIC_QUEUE_BYTES: &str = "jr_events_queue_bytes";
/// Counter: events sent to a subscriber (redeliveries included).
pub const METRIC_DELIVERED: &str = "jr_events_delivered_total";
/// Counter: events removed by an acknowledgement.
pub const METRIC_ACKED: &str = "jr_events_acked_total";
/// Counter: stored records that could not be read and were skipped (kept in storage).
pub const METRIC_CORRUPT: &str = "jr_events_corrupt_records_total";

/// Limits and timeouts of an [`EventQueue`]. Zero sizes are raised to 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueOptions {
    /// Most events queued at once.
    pub max_events: usize,
    /// Most payload and kept header bytes queued at once.
    pub max_bytes: u64,
    /// How long a delivery id is remembered for de-duplication. Zero turns it off.
    pub dedupe_window: Duration,
    /// Most delivery ids remembered; the oldest is forgotten first.
    pub max_dedupe_entries: usize,
    /// How long a queued push can absorb later pushes to the same ref. Zero (the default)
    /// turns coalescing off.
    pub coalesce_window: Duration,
    /// Timeout for each storage operation.
    pub storage_timeout: Duration,
}

impl Default for QueueOptions {
    fn default() -> Self {
        Self {
            max_events: 100_000,
            max_bytes: 4 * 1024 * 1024 * 1024,
            dedupe_window: Duration::from_secs(300),
            max_dedupe_entries: 100_000,
            coalesce_window: Duration::ZERO,
            storage_timeout: Duration::from_secs(30),
        }
    }
}

impl QueueOptions {
    fn normalised(mut self) -> Self {
        self.max_events = self.max_events.max(1);
        self.max_bytes = self.max_bytes.max(1);
        self.max_dedupe_entries = self.max_dedupe_entries.max(1);
        self.storage_timeout = self.storage_timeout.max(Duration::from_millis(1));
        self
    }
}

/// A verified webhook, ready to queue.
#[derive(Debug, Clone)]
pub struct IncomingEvent {
    /// Who sent it.
    pub provider: Provider,
    /// The provider's event type header.
    pub event_type: String,
    /// The provider's delivery id; empty when none.
    pub delivery_id: String,
    /// Repository, ref and head read from the payload.
    pub normalized: Normalized,
    /// Headers to forward with the payload.
    pub headers: Vec<pb::Header>,
    /// The body exactly as received.
    pub payload: Bytes,
    /// Accepted in observe-only mode: the adapter must never forward it.
    pub observe_only: bool,
}

/// What [`EventQueue::push`] did with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// Stored as a new event with this sequence.
    Enqueued(u64),
    /// Merged into the queued event with this sequence (coalescing).
    Coalesced(u64),
    /// The delivery id was already accepted within the de-duplication window; nothing stored.
    Duplicate,
}

/// Queue depth, for the status RPC and page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct QueueStatus {
    /// Events queued, delivered or not.
    pub queued: u64,
    /// Events sent to the current subscriber and not yet acknowledged.
    pub in_flight: u64,
    /// Payload bytes queued.
    pub bytes: u64,
    /// Whether a subscriber is connected.
    pub subscribed: bool,
    /// When the oldest queued event was accepted (unix milliseconds); 0 if none.
    pub oldest_received_unix_millis: i64,
}

type CoalesceKey = (Provider, String, String);
type DeliveryKey = (Provider, String);

#[derive(Debug)]
struct Entry {
    bytes: u64,
    received_unix_millis: i64,
    received_at: Instant,
    /// Set only for never-delivered plain ref updates accepted by this process.
    coalesce: Option<CoalesceKey>,
    coalesced: u32,
    in_flight: bool,
    writing: bool,
    attempts: u32,
}

#[derive(Debug, Default)]
struct State {
    entries: BTreeMap<u64, Entry>,
    next_seq: u64,
    bytes: u64,
    in_flight: u64,
    /// Latest queued event per coalescing key (checked on use).
    latest: HashMap<CoalesceKey, u64>,
    seen: HashMap<DeliveryKey, Instant>,
    seen_order: VecDeque<(DeliveryKey, Instant)>,
    generation: u64,
    subscribed: bool,
}

impl State {
    fn forget_expired(&mut self, now: Instant, window: Duration, max: usize) {
        while let Some((key, at)) = self.seen_order.front() {
            let expired = now.saturating_duration_since(*at) >= window;
            if !expired && self.seen_order.len() < max {
                break;
            }
            if self.seen.get(key) == Some(at) {
                self.seen.remove(key);
            }
            self.seen_order.pop_front();
        }
    }

    fn remember(&mut self, key: DeliveryKey, now: Instant) {
        self.seen.insert(key.clone(), now);
        self.seen_order.push_back((key, now));
    }

    fn remove(&mut self, seq: u64) -> Option<Entry> {
        let entry = self.entries.remove(&seq)?;
        self.bytes = self.bytes.saturating_sub(entry.bytes);
        if entry.in_flight {
            self.in_flight = self.in_flight.saturating_sub(1);
        }
        if let Some(key) = &entry.coalesce {
            if self.latest.get(key) == Some(&seq) {
                self.latest.remove(key);
            }
        }
        Some(entry)
    }

    fn reset_in_flight(&mut self) {
        for e in self.entries.values_mut() {
            e.in_flight = false;
        }
        self.in_flight = 0;
    }
}

/// What [`State::reserve`] needs to know about an incoming event.
#[derive(Clone, Copy)]
struct Slot<'a> {
    now: Instant,
    received: i64,
    size: u64,
    dedupe_key: Option<&'a DeliveryKey>,
    coalesce_key: Option<&'a CoalesceKey>,
}

impl State {
    /// Reserves a queue slot for an event, or the queued event to merge it into. Returns
    /// `(sequence, coalesced count, merged)`, or `None` for a repeated delivery id.
    fn reserve(
        &mut self,
        opts: &QueueOptions,
        slot: Slot<'_>,
    ) -> Result<Option<(u64, u32, bool)>, EventsError> {
        let Slot {
            now,
            received,
            size,
            dedupe_key,
            coalesce_key,
        } = slot;
        self.forget_expired(now, opts.dedupe_window, opts.max_dedupe_entries);
        if dedupe_key.is_some_and(|key| self.seen.contains_key(key)) {
            return Ok(None);
        }
        let target = coalesce_key.and_then(|key| {
            let seq = *self.latest.get(key)?;
            let e = self.entries.get(&seq)?;
            let mergeable = e.coalesce.as_ref() == Some(key)
                && e.attempts == 0
                && !e.in_flight
                && !e.writing
                && now.saturating_duration_since(e.received_at) < opts.coalesce_window;
            mergeable.then_some((seq, e.bytes, e.coalesced))
        });
        let reserved = if let Some((seq, old, merged_before)) = target {
            let bytes = self.bytes.saturating_sub(old).saturating_add(size);
            if bytes > opts.max_bytes {
                return Err(full(self));
            }
            self.bytes = bytes;
            if let Some(e) = self.entries.get_mut(&seq) {
                e.bytes = size;
                e.writing = true;
            }
            (seq, merged_before.saturating_add(1), true)
        } else {
            if self.entries.len() >= opts.max_events
                || self.bytes.saturating_add(size) > opts.max_bytes
            {
                return Err(full(self));
            }
            let seq = self.next_seq;
            self.next_seq = seq.saturating_add(1);
            self.bytes = self.bytes.saturating_add(size);
            self.entries.insert(
                seq,
                Entry {
                    bytes: size,
                    received_unix_millis: received,
                    received_at: now,
                    coalesce: coalesce_key.cloned(),
                    coalesced: 0,
                    in_flight: false,
                    writing: true,
                    attempts: 0,
                },
            );
            if let Some(key) = coalesce_key {
                self.latest.insert(key.clone(), seq);
            }
            (seq, 0, false)
        };
        if let Some(key) = dedupe_key {
            self.remember(key.clone(), now);
        }
        update_gauges(self);
        Ok(Some(reserved))
    }
}

/// The durable event queue over a [`BlobStore`]. Cheap to clone; clones share the queue.
pub struct EventQueue<S> {
    inner: Arc<Inner<S>>,
}

struct Inner<S> {
    store: S,
    opts: QueueOptions,
    state: Mutex<State>,
    notify: Notify,
    stop: watch::Sender<bool>,
}

impl<S> Clone for EventQueue<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> std::fmt::Debug for EventQueue<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventQueue")
            .field("opts", &self.inner.opts)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> EventQueue<S> {
    /// Opens the queue, reading every stored event back into the index.
    ///
    /// Records that cannot be read are logged, counted in [`METRIC_CORRUPT`] and skipped, but
    /// left in storage for an operator to inspect.
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts while listing or reading.
    pub async fn open(store: S, opts: QueueOptions) -> Result<Self, EventsError> {
        let opts = opts.normalised();
        let queue = Self {
            inner: Arc::new(Inner {
                store,
                opts,
                state: Mutex::new(State {
                    next_seq: 1,
                    ..State::default()
                }),
                notify: Notify::new(),
                stop: watch::Sender::new(false),
            }),
        };
        let prefix = Key::new(format!("{ROOT}/q"))?;
        let keys = queue.timed("list", queue.inner.store.list(&prefix)).await?;
        let now = Instant::now();
        let mut entries = BTreeMap::new();
        let mut bytes = 0u64;
        let mut max_seq = 0u64;
        for key in keys {
            let Some(seq) = seq_from_key(&key) else {
                tracing::warn!(key = %key, "skipping a key that is not a queued event");
                continue;
            };
            max_seq = max_seq.max(seq);
            let Some(data) = queue.timed("get", queue.inner.store.get(&key)).await? else {
                continue;
            };
            let event = match decode_record(key.as_str(), &data) {
                Ok(ev) if ev.sequence == seq => ev,
                Ok(_) => {
                    corrupt(&EventsError::Corrupt {
                        key: key.to_string(),
                        reason: "record holds a different sequence".into(),
                    });
                    continue;
                }
                Err(err) => {
                    corrupt(&err);
                    continue;
                }
            };
            let size = stored_bytes(&event.payload, &event.headers);
            bytes = bytes.saturating_add(size);
            entries.insert(
                seq,
                Entry {
                    bytes: size,
                    received_unix_millis: event.received_unix_millis,
                    received_at: now,
                    // It may have been sent before the restart: never merge into it.
                    coalesce: None,
                    coalesced: event.coalesced,
                    in_flight: false,
                    writing: false,
                    attempts: 0,
                },
            );
        }
        {
            let mut st = queue.lock();
            if !entries.is_empty() {
                tracing::info!(events = entries.len(), bytes, "recovered queued events");
            }
            st.entries = entries;
            st.bytes = bytes;
            st.next_seq = max_seq.saturating_add(1);
            update_gauges(&st);
        }
        Ok(queue)
    }

    /// The effective (normalised) options.
    pub fn options(&self) -> &QueueOptions {
        &self.inner.opts
    }

    /// Stores `event` (or merges it, or recognises it as a duplicate). Returns after the record
    /// is durably stored.
    ///
    /// Cancellation safe: once a slot is reserved, the write finishes and the slot is settled
    /// even if this future is dropped.
    ///
    /// # Errors
    ///
    /// [`EventsError::QueueFull`] when a limit is reached; storage errors and timeouts (nothing
    /// is queued then, and the delivery id is forgotten so the provider's retry is accepted).
    pub async fn push(&self, event: IncomingEvent) -> Result<PushOutcome, EventsError> {
        let now = Instant::now();
        let received = unix_millis();
        let size = stored_bytes(&event.payload, &event.headers);
        let opts = &self.inner.opts;
        let dedupe_key = (!event.delivery_id.is_empty() && !opts.dedupe_window.is_zero())
            .then(|| (event.provider, event.delivery_id.clone()));
        let coalesce_key =
            (!opts.coalesce_window.is_zero() && event.normalized.ref_update).then(|| {
                (
                    event.provider,
                    event.normalized.repository.clone(),
                    event.normalized.git_ref.clone(),
                )
            });

        // Reserve a slot (or find the event to merge into) under the lock; write outside it.
        let Some((seq, coalesced, merged)) = self.lock().reserve(
            opts,
            Slot {
                now,
                received,
                size,
                dedupe_key: dedupe_key.as_ref(),
                coalesce_key: coalesce_key.as_ref(),
            },
        )?
        else {
            return Ok(PushOutcome::Duplicate);
        };

        let record = pb::Event {
            sequence: seq,
            provider: event.provider.to_proto().into(),
            event_type: event.event_type,
            delivery_id: event.delivery_id,
            repository: event.normalized.repository,
            git_ref: event.normalized.git_ref,
            head: event.normalized.head,
            received_unix_millis: received,
            headers: event.headers,
            payload: event.payload.to_vec(),
            coalesced,
            observe_only: event.observe_only,
            delivery_attempt: 0,
            ref_change: ref_change_to_proto(event.normalized.ref_change).into(),
            repository_urls: event.normalized.repository_urls,
        };
        // The write and its bookkeeping run on their own task: if the caller is dropped (the
        // webhook's sender hung up, and hyper dropped the request), the slot reserved above
        // must still be settled, or delivery stops at this sequence until a restart.
        let queue = self.clone();
        let task = tokio::spawn(async move {
            queue
                .write(seq, merged, coalesced, received, dedupe_key, record)
                .await
        });
        match task.await {
            Ok(result) => result,
            // Only at runtime shutdown (the task never panics): the outcome is unknown.
            Err(join) => Err(EventsError::Storage(StorageError::Backend {
                op: "put",
                key: format!("sequence {seq}"),
                source: Box::new(join),
            })),
        }
    }

    /// Stores the record of a reserved slot and settles the slot: success or failure.
    async fn write(
        &self,
        seq: u64,
        merged: bool,
        coalesced: u32,
        received: i64,
        dedupe_key: Option<DeliveryKey>,
        record: pb::Event,
    ) -> Result<PushOutcome, EventsError> {
        let result = match seq_key(seq) {
            Ok(key) => {
                self.timed("put", self.inner.store.put(&key, encode_record(&record)))
                    .await
            }
            Err(e) => Err(e),
        };

        let mut st = self.lock();
        match result {
            Ok(()) => {
                if let Some(e) = st.entries.get_mut(&seq) {
                    e.writing = false;
                    if merged {
                        e.coalesced = coalesced;
                        e.received_unix_millis = received;
                    }
                }
                update_gauges(&st);
                drop(st);
                self.inner.notify.notify_waiters();
                Ok(if merged {
                    PushOutcome::Coalesced(seq)
                } else {
                    PushOutcome::Enqueued(seq)
                })
            }
            Err(err) => {
                if merged {
                    // The older payload may or may not have been replaced; it stays queued.
                    if let Some(e) = st.entries.get_mut(&seq) {
                        e.writing = false;
                        e.coalesce = None;
                    }
                } else {
                    st.remove(seq);
                }
                if let Some(key) = &dedupe_key {
                    st.seen.remove(key);
                }
                update_gauges(&st);
                drop(st);
                self.inner.notify.notify_waiters();
                Err(err)
            }
        }
    }

    /// Becomes the subscriber. Any earlier subscription ends, and events it had not
    /// acknowledged become deliverable again.
    pub fn subscribe(&self) -> Subscription<S> {
        let generation = {
            let mut st = self.lock();
            st.generation = st.generation.wrapping_add(1);
            st.subscribed = true;
            st.reset_in_flight();
            st.generation
        };
        self.inner.notify.notify_waiters();
        Subscription {
            queue: self.clone(),
            generation,
        }
    }

    /// Removes acknowledged events and their records. Returns how many were still queued.
    ///
    /// Sequences that are not queued are ignored, except that their record is deleted if one
    /// is left over (from an earlier acknowledgement whose delete failed), so retrying is
    /// safe. An event whose record is being replaced by coalescing is kept.
    ///
    /// # Errors
    ///
    /// The first storage error or timeout while deleting. The events are already out of the
    /// index; a left-over record is redelivered after a restart (at least once).
    pub async fn ack(&self, sequences: &[u64]) -> Result<u32, EventsError> {
        let mut removed = 0u32;
        let mut delete = Vec::with_capacity(sequences.len());
        {
            let mut st = self.lock();
            for &seq in sequences {
                if seq == 0 || seq >= st.next_seq {
                    continue;
                }
                if st.entries.get(&seq).is_some_and(|e| e.writing) {
                    continue;
                }
                if st.remove(seq).is_some() {
                    removed = removed.saturating_add(1);
                }
                delete.push(seq);
            }
            update_gauges(&st);
        }
        if removed > 0 {
            metrics::counter!(METRIC_ACKED).increment(u64::from(removed));
            self.inner.notify.notify_waiters();
        }
        let mut first_err = None;
        for seq in delete {
            let result = match seq_key(seq) {
                Ok(key) => self.timed("delete", self.inner.store.delete(&key)).await,
                Err(e) => Err(e),
            };
            if let Err(err) = result {
                tracing::warn!(seq, error = %err, "could not delete an acknowledged event");
                first_err.get_or_insert(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(removed),
        }
    }

    /// Current queue depth.
    pub fn status(&self) -> QueueStatus {
        let st = self.lock();
        QueueStatus {
            queued: len_u64(st.entries.len()),
            in_flight: st.in_flight,
            bytes: st.bytes,
            subscribed: st.subscribed,
            oldest_received_unix_millis: st
                .entries
                .values()
                .next()
                .map_or(0, |e| e.received_unix_millis),
        }
    }

    /// Checks that storage answers, with one cheap read.
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts.
    pub async fn check(&self) -> Result<(), EventsError> {
        let key = Key::new(format!("{ROOT}-health-probe"))?;
        self.timed("get", self.inner.store.get(&key))
            .await
            .map(drop)
    }

    /// Ends every subscription (their streams finish) and refuses new deliveries, so the
    /// gRPC server can shut down. Queued events stay stored.
    pub fn begin_shutdown(&self) {
        self.inner.stop.send_replace(true);
        self.inner.notify.notify_waiters();
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // The state is updated in small steps that never panic; a poisoned lock still holds
        // consistent data.
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn timed<T>(
        &self,
        op: &'static str,
        fut: impl Future<Output = Result<T, StorageError>>,
    ) -> Result<T, EventsError> {
        let after = self.inner.opts.storage_timeout;
        if let Ok(result) = tokio::time::timeout(after, fut).await {
            result.map_err(EventsError::from)
        } else {
            tracing::warn!(op, ?after, "storage operation timed out");
            Err(EventsError::Timeout { op, after })
        }
    }
}

/// One subscriber's view of the queue, from [`EventQueue::subscribe`]. Dropping it ends the
/// subscription; its unacknowledged events become deliverable again.
pub struct Subscription<S: BlobStore> {
    queue: EventQueue<S>,
    generation: u64,
}

impl<S: BlobStore> std::fmt::Debug for Subscription<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl<S: BlobStore> Subscription<S> {
    /// Waits for the next event to send, keeping at most `max_in_flight` unacknowledged.
    ///
    /// Returns `None` when the subscription was taken over or the queue is shutting down.
    ///
    /// # Errors
    ///
    /// Storage errors and timeouts reading the record; the event stays queued and is sent
    /// again later.
    pub async fn next(&self, max_in_flight: u64) -> Option<Result<pb::Event, EventsError>> {
        let inner = &self.queue.inner;
        let mut stop = inner.stop.subscribe();
        loop {
            let notified = inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if *stop.borrow() {
                return None;
            }
            let pick = {
                let mut st = self.queue.lock();
                if st.generation != self.generation {
                    return None;
                }
                Self::pick(&mut st, max_in_flight)
            };
            let Some((seq, attempt)) = pick else {
                tokio::select! {
                    () = &mut notified => continue,
                    _ = stop.wait_for(|s| *s) => return None,
                }
            };
            match self.read(seq).await {
                Ok(Some(mut event)) => {
                    event.delivery_attempt = attempt;
                    metrics::counter!(METRIC_DELIVERED).increment(1);
                    return Some(Ok(event));
                }
                Ok(None) => {
                    // Record gone (removed by hand?) or unreadable: drop it from the index
                    // and go on with the next event. Unreadable records stay in storage.
                    let mut st = self.queue.lock();
                    st.remove(seq);
                    update_gauges(&st);
                }
                Err(err) => {
                    let mut st = self.queue.lock();
                    let current = st.generation == self.generation;
                    let released = st
                        .entries
                        .get_mut(&seq)
                        .filter(|e| e.in_flight && current)
                        .map(|e| e.in_flight = false)
                        .is_some();
                    if released {
                        st.in_flight = st.in_flight.saturating_sub(1);
                    }
                    return Some(Err(err));
                }
            }
        }
    }

    fn pick(st: &mut State, max_in_flight: u64) -> Option<(u64, u32)> {
        if st.in_flight >= max_in_flight.max(1) {
            return None;
        }
        let (&seq, entry) = st.entries.iter_mut().find(|(_, e)| !e.in_flight)?;
        if entry.writing {
            return None;
        }
        entry.in_flight = true;
        entry.attempts = entry.attempts.saturating_add(1);
        let attempt = entry.attempts;
        st.in_flight = st.in_flight.saturating_add(1);
        Some((seq, attempt))
    }

    async fn read(&self, seq: u64) -> Result<Option<pb::Event>, EventsError> {
        let key = seq_key(seq)?;
        let Some(data) = self
            .queue
            .timed("get", self.queue.inner.store.get(&key))
            .await?
        else {
            tracing::warn!(seq, "queued event has no record; skipping it");
            return Ok(None);
        };
        match decode_record(key.as_str(), &data) {
            Ok(ev) => Ok(Some(ev)),
            Err(err) => {
                corrupt(&err);
                Ok(None)
            }
        }
    }
}

impl<S: BlobStore> Drop for Subscription<S> {
    fn drop(&mut self) {
        let released = {
            let mut st = self.queue.lock();
            if st.generation == self.generation && st.subscribed {
                st.subscribed = false;
                st.reset_in_flight();
                true
            } else {
                false
            }
        };
        if released {
            self.queue.inner.notify.notify_waiters();
        }
    }
}

/// The wire form of a [`RefChange`].
fn ref_change_to_proto(c: RefChange) -> pb::RefChange {
    match c {
        RefChange::Unknown => pb::RefChange::Unspecified,
        RefChange::Created => pb::RefChange::Created,
        RefChange::Updated => pb::RefChange::Updated,
        RefChange::Deleted => pb::RefChange::Deleted,
    }
}

fn full(st: &State) -> EventsError {
    EventsError::QueueFull {
        events: st.entries.len(),
        bytes: st.bytes,
    }
}

fn corrupt(err: &EventsError) {
    metrics::counter!(METRIC_CORRUPT).increment(1);
    tracing::error!(error = %err, "skipping an unreadable queued event; its record is kept");
}

#[allow(
    clippy::cast_precision_loss,
    reason = "gauges are f64; precision above 2^53 does not matter"
)]
fn update_gauges(st: &State) {
    metrics::gauge!(METRIC_QUEUE_EVENTS).set(st.entries.len() as f64);
    metrics::gauge!(METRIC_QUEUE_BYTES).set(st.bytes as f64);
}

fn seq_key(seq: u64) -> Result<Key, EventsError> {
    Ok(Key::new(format!("{ROOT}/q/{seq:0SEQ_DIGITS$}"))?)
}

fn seq_from_key(key: &Key) -> Option<u64> {
    let name = key.as_str().strip_prefix(ROOT)?.strip_prefix("/q/")?;
    if name.len() != SEQ_DIGITS || !name.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    name.parse().ok().filter(|s| *s > 0)
}

/// What an event counts against `max_bytes`: its payload and the headers kept with it, which
/// are as much the sender's choice as the payload.
fn stored_bytes(payload: &[u8], headers: &[pb::Header]) -> u64 {
    headers.iter().fold(len_u64(payload.len()), |n, h| {
        n.saturating_add(len_u64(h.name.len()))
            .saturating_add(len_u64(h.value.len()))
    })
}

fn len_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Milliseconds since the Unix epoch (0 if the clock is before it).
fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_roundtrip() {
        let k = seq_key(42).unwrap();
        assert_eq!(k.as_str(), "events/q/00000000000000000042");
        assert_eq!(seq_from_key(&k), Some(42));
        for bad in [
            "events/q/42",
            "events/q/0000000000000000004x",
            "events/x/00000000000000000042",
        ] {
            assert_eq!(seq_from_key(&Key::new(bad).unwrap()), None, "{bad}");
        }
        assert_eq!(seq_from_key(&seq_key(0).unwrap()), None);
    }

    #[test]
    fn options_are_normalised() {
        let o = QueueOptions {
            max_events: 0,
            max_bytes: 0,
            dedupe_window: Duration::ZERO,
            max_dedupe_entries: 0,
            coalesce_window: Duration::ZERO,
            storage_timeout: Duration::ZERO,
        }
        .normalised();
        assert_eq!(o.max_events, 1);
        assert_eq!(o.max_bytes, 1);
        assert_eq!(o.max_dedupe_entries, 1);
        assert_eq!(o.storage_timeout, Duration::from_millis(1));
    }

    #[test]
    fn seen_ids_are_bounded_and_expire() {
        let mut st = State::default();
        let t0 = Instant::now();
        for i in 0..5 {
            st.remember((Provider::GitHub, format!("d{i}")), t0);
        }
        st.forget_expired(t0, Duration::from_secs(60), 3);
        assert_eq!(st.seen.len(), 2);
        st.forget_expired(t0 + Duration::from_secs(61), Duration::from_secs(60), 3);
        assert!(st.seen.is_empty() && st.seen_order.is_empty());
    }
}
