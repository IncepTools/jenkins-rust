# `jr-fingerprints`: fingerprint storage

Status: **Draft** · Phase 1 · Order 3

## Problem

A fingerprint (`hudson.model.Fingerprint`) records which builds produced or used a file, keyed
by its MD5. By default each one is a separate XML file under
`$JENKINS_HOME/fingerprints/<xx>/<yy>/<md5>.xml`. Busy controllers end up with millions of tiny
files, slow cleanup (`FingerprintCleanupThread`), and file-system strain.

## Extension point

**JEP-226 (pluggable fingerprint storage)**, in core:
`jenkins.fingerprints.FingerprintStorage`, configured through `GlobalFingerprintConfiguration`.

```java
public abstract void save(Fingerprint fp) throws IOException;
public abstract @CheckForNull Fingerprint load(String id) throws IOException;
public abstract void delete(String id) throws IOException;
public abstract boolean isReady();
public abstract void iterateAndCleanupFingerprints(TaskListener taskListener);
```

The stock implementation is `jenkins.fingerprints.FileFingerprintStorage`. Study the existing
Redis and PostgreSQL fingerprint storage plugins created for JEP-226 before starting.

## Design

- The adapter serialises a `Fingerprint` to XML with Jenkins' own XStream (so plugin
  `FingerprintFacet`s round-trip unchanged) and sends `{id, xml, job refs}` to the service.
- `jr-fingerprints` stores rows in SQLite or PostgreSQL:

```sql
CREATE TABLE fingerprint (
  id          CHAR(32) PRIMARY KEY,   -- MD5 hex
  xml         BYTEA NOT NULL,         -- zstd-compressed XStream XML, opaque to the service
  file_name   TEXT,
  created_at  TIMESTAMPTZ NOT NULL,
  updated_at  TIMESTAMPTZ NOT NULL
);
CREATE TABLE fingerprint_usage (
  fingerprint_id CHAR(32) REFERENCES fingerprint(id) ON DELETE CASCADE,
  job_full_name  TEXT NOT NULL,
  build_from     INT NOT NULL,
  build_to       INT NOT NULL
);
CREATE INDEX ON fingerprint_usage (job_full_name);
```

- The usage table makes cleanup a set-based query ("usages whose builds no longer exist")
  instead of loading every file.
- The XML stays opaque to the service. Rust never needs to understand plugin facets.

## Compatibility

- `/fingerprint/<md5>/` pages and `Fingerprint` API calls return the same data.
- An import command reads the existing `fingerprints/` tree. An export command writes it back.

## Failure behaviour

`isReady()` returns false when the service is down. Core then treats fingerprinting as
unavailable, so builds continue and fingerprint recording is skipped with a warning.

## Open questions

- Is the gain large enough on its own, or should this ship together with `jr-history`'s database?
