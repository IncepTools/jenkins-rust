# ADR-0008: Build history as a derived read index on listener events

- **Status:** Proposed
- **Date:** 2026-12-23
- **Deciders:** maintainers

## Context

Jenkins loads builds lazily from `jobs/<job>/builds/<n>/build.xml` through
`jenkins.model.lazy.AbstractLazyLoadRunMap`. History search, status filters, long trends and
questions across jobs load many builds; the B5 mixed profile of the stock 2.595 baseline spends
13% of Java CPU in lazy build loading (`RunMap.retrieve` → `XmlFile.unmarshal`).

There is no public extension point for where builds come from: subclassing
`AbstractLazyLoadRunMap` is `@Restricted(NoExternalUse.class)` and `RunMap` is final. The history
widget is added by `WidgetFactory` extensions, which a plugin can add to but not replace. The
interface the widget renders, `HistoricalBuild`, is `@Restricted(Beta.class)`. Public listener
events (`RunListener`, `SaveableListener`, `ItemListener`) report every build start, finish, edit
and delete, and every job rename, move and delete. Facts and file paths:
[history design, upstream facts](../components/history.md#upstream-facts).

The other services store through `jr_storage::BlobStore`. AGENTS.md rules out a second state
database inside Jenkins.

## Options considered

1. **Wait for the build-record storage JEP.** Pros: one design, the index authoritative. Cons:
   nothing ships until upstream accepts a core change; no evidence for the JEP in the meantime.
2. **Intercept stock URLs** (`PluginServletFilter` on the history widget and `api/json`). Pros:
   stock pages get faster. Cons: the answers must be byte-identical to Stapler's export of every
   plugin's actions, which a summary cannot reproduce; breaks rule 1 ("no functional change").
3. **A derived read index fed by listener events and a backfill, serving new pages only**, with
   `build.xml` always authoritative. Pros: public extension points only; stock pages untouched;
   can be dropped and rebuilt; climbs the migration ladder with equivalence measured against
   stock filtering of `Run` objects. Cons: speeds up only new pages; events can be lost (detected
   in `VERIFY`, repaired by backfill); the backfill pays stock's load cost once.
4. **Option 3 on SQLite** instead of `BlobStore`. Pros: ad-hoc queries and secondary indexes.
   Cons: a C dependency, a second storage stack to operate, and no query in milestone 1 needs it.

## Decision

Option 3 on `BlobStore`: `jr-history` is a derived, read-side index of build summaries, fed by
`RunListener`, `SaveableListener` and `ItemListener` events and a backfill, read only by the
adapter's own pages, stored as per-job head and 128-build chunk records in a `BlobStore`. The
adapter decides every permission; the service returns builds only of jobs a request names.

## Consequences

- Stock pages, APIs and widgets are unchanged; the gain is limited to new pages until a JEP or an
  owner decision on the Beta `HistoricalBuild` API.
- The index must never be treated as a source of truth: no feature may depend on data that only
  the index holds.
- Write order (bounds superset, unlisted chunks never read) replaces transactions; it is tested
  for every crash point.
- One `jr-history` per index; it is the only writer of its storage.
- `VERIFY` data on index-versus-`build.xml` disagreement becomes evidence for the step 2 JEP.

## Revisit when

- A query needs an index the chunk bounds cannot give (bench evidence): reconsider SQLite.
- The build-record storage JEP is accepted: the index may become authoritative.
- `HistoricalBuild` becomes public API: feed the stock widget from the index.
