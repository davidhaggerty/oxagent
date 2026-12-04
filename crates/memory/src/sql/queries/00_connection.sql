-- Connection bootstrap + schema-version bookkeeping (per-checkout PRAGMAs,
-- schema_migrations stamping, current-version read).
-- name: open_connection_pragmas
-- busy_timeout MUST come first: journal_mode = WAL below writes the database
-- header, and r2d2 creates its initial connections concurrently — without a
-- wait budget already in place a racing connection fails instantly with
-- SQLITE_BUSY ("database is locked") instead of waiting for the winner.
PRAGMA busy_timeout = 5000;
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA cache_size = -65536;
PRAGMA temp_store = MEMORY;
-- Memory-map the database for reads. Up to this many bytes of the DB file are
-- mapped into the process address space, letting SQLite satisfy cache-miss
-- reads via the page cache instead of read() syscalls. Larger than the typical
-- OxAgent database, so effectively the whole file is mmapped; capped to stay
-- sane on 32-bit targets (harmless on 64-bit, which is all we support).
PRAGMA mmap_size = 268435456;
-- WAL hygiene. wal_autocheckpoint is SQLite's default (1000 pages ≈ 4 MB), set
-- explicitly so the policy is visible here. journal_size_limit truncates the
-- WAL file back to this size after a checkpoint resets it — without a cap the
-- WAL only ever grows between resets, and a checkpoint blocked by a pinned
-- reader snapshot leaves the bloat on disk permanently (observed live: a
-- 12 MB WAL, 3× the autocheckpoint threshold, that no checkpoint had drained
-- for five hours and that survived a gateway restart).
PRAGMA wal_autocheckpoint = 1000;
PRAGMA journal_size_limit = 8388608;
-- name: checkout_connection_pragmas
-- The per-CHECKOUT subset of `open_connection_pragmas`, applied by the pool's
-- connection customizer on every acquire. Connection-scoped settings must be
-- re-applied per checkout (the pool hands out recycled connections);
-- `journal_mode = WAL` is NOT among them — it persists in the database header
-- and is already applied by the warm-up open in `SqliteMemoryStore::new`, so
-- repeating it per checkout only re-runs a statement whose answer cannot
-- change. Ordering: busy_timeout first, for the same reason as the full batch.
PRAGMA busy_timeout = 5000;
PRAGMA foreign_keys = ON;
PRAGMA synchronous = NORMAL;
PRAGMA cache_size = -65536;
PRAGMA temp_store = MEMORY;
PRAGMA mmap_size = 268435456;
PRAGMA wal_autocheckpoint = 1000;
PRAGMA journal_size_limit = 8388608;
-- name: insert_schema_migration
INSERT INTO schema_migrations (version) VALUES (?1)
-- name: schema_migrations_table_exists
SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'
-- name: current_schema_version
SELECT COALESCE(MAX(version), 0) FROM schema_migrations
