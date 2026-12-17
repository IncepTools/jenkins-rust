package io.github.jenkinsrust.common;

import edu.umd.cs.findbugs.annotations.CheckForNull;
import edu.umd.cs.findbugs.annotations.NonNull;

/**
 * The stages of the migration ladder (docs/10-migration-plan.md §10.3) as an adapter's own enum,
 * declared lowest stage first: automatic rollback drops one stage, and a rollback is in force
 * only while the stage rolled back to is below the configured one.
 */
public final class MigrationLadder {

    private MigrationLadder() {}

    /**
     * @param stage a stage
     * @param <E> the adapter's stage enum, lowest stage first
     * @return the stage below, or null for the lowest stage
     */
    public static <E extends Enum<E>> @CheckForNull E lower(@NonNull E stage) {
        return stage.ordinal() == 0 ? null : stage.getDeclaringClass().getEnumConstants()[stage.ordinal() - 1];
    }

    /**
     * @param configured the configured stage
     * @param rolledBackTo the stage recorded by the last automatic rollback, or null
     * @param <E> the adapter's stage enum, lowest stage first
     * @return the rollback stage while it is below the configured one, otherwise null
     */
    public static <E extends Enum<E>> @CheckForNull E rollbackInForce(@NonNull E configured, @CheckForNull E rolledBackTo) {
        return rolledBackTo != null && rolledBackTo.ordinal() < configured.ordinal() ? rolledBackTo : null;
    }

    /**
     * @param configured the configured stage
     * @param rolledBackTo the stage recorded by the last automatic rollback, or null
     * @param <E> the adapter's stage enum, lowest stage first
     * @return the stage in force
     */
    public static <E extends Enum<E>> @NonNull E effective(@NonNull E configured, @CheckForNull E rolledBackTo) {
        E r = rollbackInForce(configured, rolledBackTo);
        return r != null ? r : configured;
    }
}
