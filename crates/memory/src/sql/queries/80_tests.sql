-- Test-only named SQL blocks. These queries are used exclusively by the
-- #[cfg(test)] module in sqlite/mod.rs and are not part of the production
-- query surface.

-- name: test_table_exists
SELECT name FROM sqlite_master WHERE name = ?1
-- name: test_count_table
SELECT COUNT(*) FROM {table}
-- name: test_worker_status
SELECT status FROM session_worker_state
