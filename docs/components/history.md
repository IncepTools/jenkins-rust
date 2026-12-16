# `jr-history`: build history index

Status: **Draft** · Phase 2

## Problem

Build records live in `jobs/<job>/builds/<n>/build.xml`. Jenkins loads them lazily through
`jenkins.model.lazy.AbstractLazyLoadRunMap`, keeping `BuildReference`s that can be dropped and
re-read. Even so, on jobs with thousands of builds:

- history widgets, trend graphs and `/api/json?tree=builds[...]` load many `build.xml` files,
- each loaded `Run` brings all its plugin `Action`s into heap,
- searching ("which builds failed on branch X last week?") means reading every build.

There is **no extension point** for where build records come from. The filesystem is built into
`AbstractLazyLoadRunMap` and `Run`.

## Two-step plan

### Step 1: read-only index (no core change)

A plugin listens to `RunListener.onCompleted`/`onDeleted` and `ItemListener` events, and sends a
**summary** of each build to `jr-history`:

```
job_full_name, number, result, start_time, duration, causes, branch (if multibranch),
node, test counts (if junit present), artifact count, description, display_name
```

This summary drives:

- a fast history and search page, and a REST endpoint (`/jr-history/api/...`) served by the
  adapter with Jenkins permission checks,
- trend data without loading `Run` objects.

Stock pages are untouched. This step adds new, faster pages; it does not replace existing ones.

### Step 2: pluggable build-record storage (needs a JEP)

Propose a core extension point, for example `RunStorage`, that abstracts how `AbstractLazyLoadRunMap`
finds, loads, and saves `Run` XML. The default implementation is today's filesystem code. With
`jr-history` as a backend:

- `build.xml` content (opaque XStream XML, compressed) stored in PostgreSQL,
- the index from step 1 becomes authoritative for listing and lookup,
- startup no longer scans build directories.

The JEP and core PR are written in Java. `jr-history` is one consumer of them.

## Risks

- Plugins that read `build.xml` or the builds directory directly. PCT plus a code search across
  `jenkinsci` will list them before the JEP.
- `Run` objects are mutable and saved from many places (`Run.save()`). The storage API has to
  preserve save ordering and atomicity.

## Open questions

- Is an SQLite-per-controller backend good enough, or is PostgreSQL required?
- Should step 1 also back the stock "Build History" widget via an adapter?
