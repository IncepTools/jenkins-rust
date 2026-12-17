package io.github.jenkinsrust.fingerprints;

import hudson.Extension;
import hudson.XmlFile;
import hudson.model.Fingerprint;
import hudson.model.Saveable;
import hudson.model.listeners.SaveableListener;
import java.util.logging.Level;
import java.util.logging.Logger;

/**
 * Stages 1 and 2: notices every fingerprint the stock file storage saves (core's
 * {@code FileFingerprintStorage.save} fires {@link SaveableListener#onChange}) and hands it to
 * {@link ShadowCopier}. Does nothing while the adapter is off. Runs on the saving thread while it
 * holds the fingerprint's monitor, so it only snapshots and queues; it never does network I/O.
 *
 * <p>Deletions are not visible here (the stock storage fires no event for them); the sync job
 * ({@link FingerprintSync}) removes copies whose stock file is gone.
 */
@Extension
public class StockSaveListener extends SaveableListener {

    private static final Logger LOGGER = Logger.getLogger(StockSaveListener.class.getName());

    @Override
    public void onChange(Saveable o, XmlFile file) {
        if (o instanceof Fingerprint fp) {
            try {
                ShadowCopier.get().offer(fp);
            } catch (RuntimeException e) {
                // Never let the copy affect the stock save (for example during startup or shutdown).
                LOGGER.log(Level.FINE, "not copying fingerprint " + fp.getHashString(), e);
            }
        }
    }
}
