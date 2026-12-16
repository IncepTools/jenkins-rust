package io.github.jenkinsrust.logd;

import edu.umd.cs.findbugs.annotations.NonNull;
import hudson.model.TaskListener;
import java.io.IOException;
import java.io.OutputStream;
import java.util.logging.Level;
import java.util.logging.Logger;
import org.jenkinsci.plugins.workflow.log.OutputStreamTaskListener;

/**
 * Writes every byte to the stock log stream first, then queues a copy for jr-logd. The copy
 * never throws and never blocks, so the stock write path keeps its exact behaviour.
 */
final class TeeOutputStream extends OutputStream {

    private static final Logger LOGGER = Logger.getLogger(TeeOutputStream.class.getName());

    private final TaskListener stockListener;
    private final OutputStream stock;
    private final ShadowSession session;
    private final boolean overall;
    private boolean closed;

    TeeOutputStream(@NonNull TaskListener stockListener, @NonNull ShadowSession session, boolean overall) {
        this.stockListener = stockListener;
        this.stock = stockListener instanceof OutputStreamTaskListener o ? o.getOutputStream() : stockListener.getLogger();
        this.session = session;
        this.overall = overall;
    }

    @Override
    public void write(int b) throws IOException {
        write(new byte[] {(byte) b}, 0, 1);
    }

    @Override
    public void write(@NonNull byte[] b, int off, int len) throws IOException {
        synchronized (session.writeLock) {
            stock.write(b, off, len); // throws exactly as stock would; then nothing is copied
            session.offer(b, off, len);
        }
    }

    @Override
    public void flush() throws IOException {
        stock.flush();
    }

    @Override
    public void close() throws IOException {
        synchronized (session.writeLock) {
            if (closed) {
                return;
            }
            closed = true;
        }
        try {
            if (stockListener instanceof AutoCloseable c) {
                c.close();
            } else {
                stock.close();
            }
        } catch (IOException | RuntimeException e) {
            throw e;
        } catch (Exception e) {
            throw new IOException(e);
        } finally {
            if (overall) {
                session.finish();
            }
        }
        LOGGER.log(Level.FINEST, "closed {0} listener", overall ? "overall" : "node");
    }
}
