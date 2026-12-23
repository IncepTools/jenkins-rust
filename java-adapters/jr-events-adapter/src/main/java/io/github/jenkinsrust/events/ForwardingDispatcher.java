package io.github.jenkinsrust.events;

import edu.umd.cs.findbugs.annotations.NonNull;
import io.github.jenkinsrust.proto.events.v1.Event;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Hands the events of one {@code Subscribe} stream to a fixed pool of worker threads, keeping the
 * order of events that share a key, and acknowledges handled events in batches.
 *
 * <p><b>Order.</b> Each event belongs to a <em>lane</em>, named by its key (provider and
 * repository, {@link #keyOf}). A lane runs one event at a time, in stream order (which is queue
 * order); different lanes run in parallel. A lane whose event was handed on stays busy until that
 * event's {@code Ack} succeeded, so the next event of the same repository is never forwarded
 * while an earlier one could still be sent again.
 *
 * <p><b>Acknowledgements.</b> An event is only acknowledged after the {@link Handler} said so
 * ({@link Outcome#ACK}: the endpoint accepted it, or it was compared or fired). Acks are batched:
 * the worker that finds no Ack call running sends every sequence waiting at that moment in one
 * call, and goes on until none is waiting; the others go back to work at once. At most one Ack call
 * runs at a time.
 *
 * <p><b>Failure.</b> {@link Outcome#FAIL}, or an Ack that failed, stops the dispatcher: events not
 * started yet are dropped without being acknowledged (jr-events sends them again after the next
 * {@code Subscribe}, in order), events being handled finish, and those accepted are still
 * acknowledged. {@link #finish} waits for that, so a new stream never overlaps the old one.
 *
 * <p><b>Bounds.</b> jr-events sends at most {@code max_in_flight} unacknowledged events, which
 * bounds the events held here. {@link #submit} also blocks while the payloads held exceed
 * {@code maxBufferedBytes} (one event is always admitted), so large payloads cannot add up; the
 * stream then stops being read and gRPC flow control holds the rest in jr-events. No Jenkins lock
 * is taken.
 */
final class ForwardingDispatcher {

    private static final Logger LOGGER = Logger.getLogger(ForwardingDispatcher.class.getName());

    /** What a worker does after handling one event. */
    enum Outcome {
        /** Acknowledge the event; its lane waits for the Ack. */
        ACK,
        /** Leave the event unacknowledged (held) and go on with its lane. */
        CONTINUE,
        /** Stop: leave this and every later event unacknowledged; the stream is reopened. */
        FAIL
    }

    /** Handles one event on a worker thread. Must not throw; a RuntimeException counts as FAIL. */
    @FunctionalInterface
    interface Handler {
        @NonNull
        Outcome handle(@NonNull Event event) throws InterruptedException;
    }

    /** Sends one Ack call for the sequences, in this order. */
    @FunctionalInterface
    interface Acker {
        /** @return true if jr-events confirmed the Ack */
        boolean ack(@NonNull List<Long> sequences);
    }

    private static final class Lane {
        final String key;
        final ArrayDeque<Event> pending = new ArrayDeque<>();
        /** An event of this lane is being handled or waits for its Ack. */
        boolean busy;
        /** Queued in {@link #ready}. */
        boolean ready;

        Lane(String key) {
            this.key = key;
        }
    }

    private record Accepted(long sequence, Lane lane, long bytes) {}

    private final Handler handler;
    private final Acker acker;
    private final Runnable onFailure;
    private final long maxBufferedBytes;
    private final Thread[] workers;

    private final Object lock = new Object();
    // Guarded by lock.
    private final Map<String, Lane> lanes = new HashMap<>();
    private final ArrayDeque<Lane> ready = new ArrayDeque<>();
    private final List<Accepted> toAck = new ArrayList<>();
    private boolean acking;
    private long bufferedBytes;
    private boolean failed;
    private boolean closed;

    /**
     * Starts the worker threads.
     *
     * @param workers worker threads, at least 1
     * @param maxBufferedBytes payload bytes held before {@link #submit} blocks
     * @param handler handles one event
     * @param acker sends one Ack call
     * @param onFailure called once, on the failing thread, when the dispatcher stops after a
     *     failure (ends the stream)
     * @param name thread name prefix
     */
    ForwardingDispatcher(int workers, long maxBufferedBytes, @NonNull Handler handler, @NonNull Acker acker,
            @NonNull Runnable onFailure, @NonNull String name) {
        this.handler = handler;
        this.acker = acker;
        this.onFailure = onFailure;
        this.maxBufferedBytes = Math.max(1, maxBufferedBytes);
        this.workers = new Thread[Math.max(1, workers)];
        for (int i = 0; i < this.workers.length; i++) {
            Thread t = new Thread(this::work, name + " #" + (i + 1));
            t.setDaemon(true);
            this.workers[i] = t;
        }
        for (Thread t : this.workers) {
            t.start();
        }
    }

    /**
     * The lane of an event: its provider and repository. Events without a repository share one
     * lane per provider, so they keep their order among themselves.
     */
    static @NonNull String keyOf(@NonNull Event e) {
        return e.getProviderValue() + ":" + e.getRepository();
    }

    /**
     * Queues an event behind the earlier events of its lane. Blocks while the held payloads exceed
     * the budget.
     *
     * @return false if the dispatcher stopped (failure or {@link #finish}); the event was not taken
     * @throws InterruptedException if the reading thread was interrupted while waiting
     */
    boolean submit(@NonNull Event e) throws InterruptedException {
        long bytes = e.getPayload().size();
        synchronized (lock) {
            while (!failed && !closed && bufferedBytes > 0 && bufferedBytes + bytes > maxBufferedBytes) {
                lock.wait();
            }
            if (failed || closed) {
                return false;
            }
            bufferedBytes += bytes;
            Lane lane = lanes.computeIfAbsent(keyOf(e), Lane::new);
            lane.pending.addLast(e);
            makeReady(lane);
            return true;
        }
    }

    /** @return whether a failure stopped the dispatcher */
    boolean failed() {
        synchronized (lock) {
            return failed;
        }
    }

    /**
     * Stops taking events, drops those not started (unacknowledged), and waits until the events
     * being handled are finished and the accepted ones acknowledged.
     *
     * @param interrupt interrupt the workers first (Jenkins is stopping)
     * @param waitMillis longest wait
     * @return true if everything finished within the wait
     */
    boolean finish(boolean interrupt, long waitMillis) {
        synchronized (lock) {
            closed = true;
            dropPending();
            lock.notifyAll();
        }
        if (interrupt) {
            for (Thread t : workers) {
                t.interrupt();
            }
        }
        long end = System.currentTimeMillis() + waitMillis;
        for (Thread t : workers) {
            long left = end - System.currentTimeMillis();
            if (left <= 0) {
                break;
            }
            try {
                t.join(left);
            } catch (InterruptedException ex) {
                Thread.currentThread().interrupt();
                break;
            }
        }
        boolean done = true;
        for (Thread t : workers) {
            done &= !t.isAlive();
        }
        if (!done) {
            LOGGER.log(Level.WARNING, "jr-events adapter: forwards still running after {0} ms; the stream is "
                    + "reopened anyway, so an event may be forwarded twice", waitMillis);
        }
        return done;
    }

    private void makeReady(Lane lane) {
        if (!lane.busy && !lane.ready && !lane.pending.isEmpty()) {
            lane.ready = true;
            ready.addLast(lane);
            lock.notifyAll();
        }
    }

    /** Drops every event not started; they stay queued in jr-events. Caller holds lock. */
    private void dropPending() {
        for (Lane lane : lanes.values()) {
            for (Event e : lane.pending) {
                bufferedBytes -= e.getPayload().size();
            }
            lane.pending.clear();
            lane.ready = false;
        }
        ready.clear();
        lanes.values().removeIf(l -> !l.busy);
    }

    /**
     * Marks the dispatcher failed and drops the events not started. Caller holds lock, and must do
     * this before freeing the failed event's lane, or another worker could start the next event of
     * that repository.
     *
     * @return true for the first failure (the caller then runs {@code onFailure}, outside the lock)
     */
    private boolean markFailed() {
        boolean first = !failed;
        failed = true;
        dropPending();
        lock.notifyAll();
        return first;
    }

    private void work() {
        while (true) {
            Lane lane;
            Event e;
            synchronized (lock) {
                while (ready.isEmpty()) {
                    if (closed || failed) {
                        // Nothing becomes ready any more. An Ack still waiting is sent by the
                        // worker that is acking: it loops until none is left.
                        return;
                    }
                    try {
                        lock.wait();
                    } catch (InterruptedException ex) {
                        // Only finish(true) interrupts, after setting closed: re-checked above.
                    }
                }
                lane = ready.removeFirst();
                lane.ready = false;
                e = lane.pending.removeFirst();
                lane.busy = true;
            }
            Outcome outcome;
            try {
                outcome = handler.handle(e);
            } catch (InterruptedException ex) {
                outcome = Outcome.FAIL;
            } catch (RuntimeException ex) {
                LOGGER.log(Level.WARNING, "jr-events adapter: handling event #" + e.getSequence() + " failed", ex);
                EventsStats.get().error(ex.toString());
                outcome = Outcome.FAIL;
            }
            long bytes = e.getPayload().size();
            boolean flush = false;
            boolean firstFailure = false;
            synchronized (lock) {
                if (outcome == Outcome.FAIL) {
                    firstFailure = markFailed();
                }
                if (outcome == Outcome.ACK) {
                    toAck.add(new Accepted(e.getSequence(), lane, bytes));
                    if (!acking) {
                        acking = true;
                        flush = true;
                    }
                } else {
                    release(lane, bytes);
                }
                lock.notifyAll();
            }
            if (firstFailure) {
                onFailure.run();
            }
            if (flush) {
                flushAcks();
            }
        }
    }

    /** Frees a lane after its event; caller holds lock. */
    private void release(Lane lane, long bytes) {
        bufferedBytes -= bytes;
        lane.busy = false;
        if (lane.pending.isEmpty()) {
            if (lanes.get(lane.key) == lane) {
                lanes.remove(lane.key);
            }
        } else if (!failed && !closed) {
            makeReady(lane);
        }
    }

    /** Sends Acks until none is waiting. Only one thread runs this at a time ({@code acking}). */
    private void flushAcks() {
        while (true) {
            List<Accepted> batch;
            synchronized (lock) {
                if (toAck.isEmpty()) {
                    acking = false;
                    lock.notifyAll();
                    return;
                }
                batch = new ArrayList<>(toAck);
                toAck.clear();
            }
            List<Long> seqs = new ArrayList<>(batch.size());
            for (Accepted a : batch) {
                seqs.add(a.sequence());
            }
            boolean ok;
            try {
                ok = acker.ack(seqs);
            } catch (RuntimeException ex) {
                LOGGER.log(Level.WARNING, "jr-events adapter: Ack failed", ex);
                EventsStats.get().error(ex.toString());
                ok = false;
            }
            boolean firstFailure = false;
            synchronized (lock) {
                if (!ok) {
                    firstFailure = markFailed();
                }
                for (Accepted a : batch) {
                    release(a.lane(), a.bytes());
                }
                lock.notifyAll();
            }
            if (firstFailure) {
                onFailure.run();
            }
        }
    }
}
