package io.github.jenkinsrust.events;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.ArrayList;
import java.util.List;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

/** The comparison of jr-events and stock deliveries, without Jenkins. */
class ObservationLedgerTest {

    private final List<String> outcomes = new ArrayList<>();
    private final ObservationLedger ledger = new ObservationLedger((equal, detail) -> outcomes.add(equal ? "match" : detail));

    @AfterEach
    void restoreWindow() {
        ObservationLedger.matchWindowMillis = 5 * 60 * 1000L;
    }

    @Test
    void matchesInEitherOrder() {
        ledger.recordStock("github", "a", 0);
        assertTrue(ledger.recordJrEvents(1, "github", "a", true, 10));
        assertTrue(ledger.recordJrEvents(2, "gitea", "b", true, 20));
        ledger.recordStock("gitea", "b", 30);
        assertEquals(2, ledger.counts().matched());
        assertEquals(0, ledger.counts().pending());
        assertEquals(List.of("match", "match"), outcomes);
    }

    @Test
    void sameIdFromAnotherProviderIsNotAMatch() {
        ledger.recordStock("github", "a", 0);
        ledger.recordJrEvents(1, "gitlab", "a", true, 0);
        assertEquals(0, ledger.counts().matched());
        assertEquals(2, ledger.counts().pending());
    }

    @Test
    void loneEntriesExpireAfterTheWindow() {
        ObservationLedger.matchWindowMillis = 100;
        ledger.recordJrEvents(1, "github", "only-jr", true, 0);
        ledger.recordStock("github", "only-stock", 50);
        ledger.sweep(100);
        assertEquals(1, ledger.counts().onlyJrEvents());
        assertEquals(0, ledger.counts().onlyStock());
        ledger.sweep(150);
        assertEquals(1, ledger.counts().onlyStock());
        assertEquals(0, ledger.counts().pending());
        assertEquals(2, outcomes.size());
        assertTrue(outcomes.get(0).contains("github:only-jr"), outcomes.get(0));
        assertTrue(outcomes.get(1).contains("github:only-stock"), outcomes.get(1));
    }

    @Test
    void redeliveriesAndUncomparableEventsAreCountedOnce() {
        assertTrue(ledger.recordJrEvents(7, "github", "", true, 0));
        assertFalse(ledger.recordJrEvents(7, "github", "", true, 0), "redelivery");
        assertTrue(ledger.recordJrEvents(8, "bitbucket", "x", false, 0));
        ledger.recordStock("github", "", 0);
        assertEquals(3, ledger.counts().uncomparable());
        assertEquals(0, ledger.counts().pending());
        assertTrue(outcomes.isEmpty());
    }

    @Test
    void bounded() {
        for (int i = 0; i < ObservationLedger.MAX_ENTRIES + 5; i++) {
            ledger.recordStock("github", "id-" + i, 0);
        }
        assertEquals(ObservationLedger.MAX_ENTRIES, ledger.counts().pending());
        assertEquals(5, ledger.counts().uncomparable());
    }

    @Test
    void refusedStockRequestsPairButAloneAreNoDiscrepancy() {
        ObservationLedger.matchWindowMillis = 100;
        ledger.recordStock("github", "real", false, 0);
        assertTrue(ledger.recordJrEvents(1, "github", "real", true, 10));
        assertEquals(1, ledger.counts().matched());

        ledger.recordStock("github", "kept", 0);
        for (int i = 0; i < ObservationLedger.MAX_ENTRIES + 5; i++) {
            ledger.recordStock("github", "forged-" + i, false, 0);
        }
        ledger.sweep(200);
        assertEquals(0, ledger.counts().uncomparable(), "a flood of refused requests evicts nothing");
        assertEquals(1, ledger.counts().onlyStock(), "only the accepted delivery is a discrepancy");
        assertEquals(List.of("match", "webhook github:kept received by the stock endpoint but not by jr-events "
                + "within the window"), outcomes);
    }

    @Test
    void pathsMatchIgnoringSlashes() {
        assertTrue(Providers.matches("github-webhook/", "github-webhook"));
        assertTrue(Providers.matches("github-webhook", "github-webhook/"));
        assertFalse(Providers.matches("github-webhook/", "github-webhook/x"));
        assertFalse(Providers.matches("", ""));
        assertEquals("a/b/", Providers.normalisePath("  //a/b/ "));
    }
}
