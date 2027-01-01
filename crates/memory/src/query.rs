//! Curated read-only rollups over the memory database.
//!
//! [`query_readonly`](crate::query_readonly) is the raw escape hatch — an
//! operator or an agent can write any SELECT. These are the questions it gets
//! asked most often, spelled once against the authoritative schema so two
//! callers cannot disagree about them, and each one carries its own bound so a
//! result can never be unbounded. Every entry is a single `SELECT` or `WITH`
//! statement, which is also what the read-only gate admits.
//!
//! Column semantics a caller would otherwise get wrong: `agent_runs.status`
//! is a lifecycle (`completed`/`llm_error`/…), not a quality verdict;
//! `provider_attempts` counts every provider call the run made, so an
//! exhausted retry ladder reads high, not broken; a benchmark cell's `status`
//! is execution and `passed`/`score` is quality; and the cache quad reads
//! "no measurement" off `cache_breakdown_calls = 0`, never a measured zero.

use std::path::Path;

use shared::error::{Error, Result};

use crate::{query_readonly, QueryRow};

/// One named report: the name a caller asks for, the one line it answers, and
/// the statement behind it.
pub struct Rollup {
    pub name: &'static str,
    pub summary: &'static str,
    pub sql: &'static str,
}

/// Every curated rollup, bounded and read-only.
pub const ROLLUPS: &[Rollup] = &[
    Rollup {
        name: "session_overview",
        summary: "Recently updated visible sessions and their latest run, including status and usage",
        sql: "WITH recent AS ( \
                  SELECT id, title, updated_at FROM sessions \
                  WHERE coalesce(json_extract(metadata_json, '$.\"oxagent.hidden\"'), 0) = 0 \
                  ORDER BY updated_at DESC, id LIMIT 20 \
              ) \
              SELECT s.id AS session_id, s.title, s.updated_at, r.run_id, r.status, r.model, \
                     r.started_at, r.finished_at, r.total_tool_calls, r.provider_attempts, \
                     r.prompt_tokens, r.completion_tokens \
              FROM recent s LEFT JOIN agent_runs r ON r.run_id = ( \
                  SELECT run_id FROM agent_runs WHERE session_id = s.id \
                  ORDER BY started_at DESC, run_id DESC LIMIT 1 \
              ) ORDER BY s.updated_at DESC, s.id LIMIT 20",
    },
    Rollup {
        name: "diagnostics_schema",
        summary: "Column names and types for session, run, step, event and approval queries (no row data)",
        sql: "WITH tables(name) AS (VALUES ('sessions'), ('agent_runs'), ('agent_run_steps'), \
                                         ('agent_run_events'), ('agent_command_approvals')) \
              SELECT t.name AS table_name, c.name AS column_name, c.type AS column_type \
              FROM tables t JOIN pragma_table_info(t.name) c \
              ORDER BY t.name, c.cid LIMIT 200",
    },
    Rollup {
        name: "recent_failures",
        summary: "Runs that failed, newest first, with the error head",
        sql: "SELECT run_id, session_id, model, status, started_at, finished_at, \
                     provider_attempts AS attempts, total_tool_calls AS calls, \
                     prompt_tokens AS prompt_tokens, \
                     substr(replace(coalesce(error, ''), char(10), ' '), 1, 200) AS error \
              FROM agent_runs \
              WHERE status NOT IN ('completed', 'succeeded', 'running', 'blocked', \
                                   'cancelled', 'canceled', 'interrupted') \
              ORDER BY started_at DESC \
              LIMIT 40",
    },
    Rollup {
        name: "failure_taxonomy",
        summary: "Failed runs grouped by the cause their error text names",
        sql: "SELECT CASE \
                       WHEN error IS NULL OR error = '' THEN '(no error text)' \
                       WHEN error LIKE '%usage_limit%' OR error LIKE '%quota%' THEN 'quota / usage limit' \
                       WHEN error LIKE '%string too long%' OR error LIKE '%string_above_max_length%' THEN 'request validation' \
                       WHEN error LIKE '%ModelDeprecated%' OR error LIKE '%model_not_found%' THEN 'model retired' \
                       WHEN error LIKE '%timed out%' OR error LIKE '%timeout%' THEN 'timeout' \
                       WHEN error LIKE '%401%' OR error LIKE '%403%' OR error LIKE '%unauthorized%' THEN 'auth' \
                       WHEN error LIKE '%429%' OR error LIKE '%rate limit%' THEN 'rate limited' \
                       WHEN error LIKE '%tool arguments%' OR error LIKE '%tool_argument%' THEN 'tool-argument parse' \
                       WHEN error LIKE '%shutdown%' OR error LIKE '%interrupted%' THEN 'interrupted' \
                       ELSE 'other' \
                     END AS cause, \
                     status, \
                     COUNT(*) AS runs, \
                     MIN(started_at) AS first_seen, \
                     MAX(started_at) AS last_seen \
              FROM agent_runs \
              WHERE status NOT IN ('completed', 'succeeded', 'running', 'blocked', \
                                   'cancelled', 'canceled', 'interrupted') \
              GROUP BY cause, status \
              ORDER BY runs DESC \
              LIMIT 40",
    },
    Rollup {
        name: "usage_by_model",
        summary: "Token, cache and retry totals per model, heaviest first",
        sql: "SELECT model, \
                     COUNT(*) AS runs, \
                     SUM(CASE WHEN status IN ('completed', 'succeeded') THEN 1 ELSE 0 END) AS clean_runs, \
                     SUM(prompt_tokens) AS prompt_tokens, \
                     SUM(completion_tokens) AS completion_tokens, \
                     SUM(cached_input_tokens) AS cached_input_tokens, \
                     SUM(coalesce(provider_attempts, 0)) AS attempts, \
                     MAX(started_at) AS last_run \
              FROM agent_runs \
              GROUP BY model \
              ORDER BY prompt_tokens DESC \
              LIMIT 25",
    },
    Rollup {
        name: "slowest_runs",
        summary: "Finished runs ranked by wall-clock, with calls and output tokens",
        sql: "SELECT run_id, session_id, model, status, started_at, \
                     ROUND((julianday(finished_at) - julianday(started_at)) * 86400.0, 1) AS seconds, \
                     total_tool_calls AS calls, \
                     completion_tokens AS out_tokens, \
                     provider_attempts AS attempts \
              FROM agent_runs \
              WHERE finished_at IS NOT NULL \
              ORDER BY seconds DESC \
              LIMIT 25",
    },
    Rollup {
        name: "approval_friction",
        summary: "Command approvals by tool and outcome, with mean resolution wait",
        sql: "SELECT tool_name, status, \
                     COUNT(*) AS requests, \
                     ROUND(AVG(CASE WHEN resolved_at IS NULL THEN NULL \
                                    ELSE (julianday(resolved_at) - julianday(requested_at)) * 86400.0 END), 2) AS avg_wait_s \
              FROM agent_command_approvals \
              GROUP BY tool_name, status \
              ORDER BY requests DESC \
              LIMIT 40",
    },
    Rollup {
        name: "event_tally",
        summary: "Run-event names by volume, newest first seen",
        sql: "SELECT name, COUNT(*) AS events, MAX(created_at) AS last_seen \
              FROM agent_run_events \
              GROUP BY name \
              ORDER BY events DESC \
              LIMIT 40",
    },
    Rollup {
        name: "benchmark_leaderboard",
        summary: "Pass rate, mean score and cost per benchmark × target agent",
        sql: "SELECT r.benchmark_id AS benchmark, \
                     t.target_agent AS agent, \
                     COUNT(*) AS cells, \
                     SUM(CASE WHEN t.status = 'passed' THEN 1 ELSE 0 END) AS passed_cells, \
                     ROUND(100.0 * SUM(CASE WHEN t.status = 'passed' THEN 1 ELSE 0 END) / COUNT(*), 1) AS pass_pct, \
                     ROUND(AVG(t.score), 3) AS avg_score, \
                     SUM(t.prompt_tokens) AS prompt_tokens, \
                     SUM(t.cached_input_tokens) AS cached_input_tokens, \
                     ROUND(SUM(coalesce(t.estimated_cost_usd, 0)), 4) AS cost_usd, \
                     MAX(t.updated_at) AS last_cell \
              FROM benchmark_task_runs t \
              JOIN benchmark_runs r ON r.run_id = t.run_id \
              WHERE t.status IN ('passed', 'failed') \
              GROUP BY r.benchmark_id, t.target_agent \
              ORDER BY pass_pct ASC, cells DESC \
              LIMIT 40",
    },
];

/// The rollup registered under `name`.
pub fn rollup(name: &str) -> Option<&'static Rollup> {
    ROLLUPS.iter().find(|rollup| rollup.name == name)
}

/// Every rollup name, comma-separated — the did-you-mean half of an unknown
/// name's error and the catalog a caller lists.
pub fn rollup_names() -> String {
    ROLLUPS
        .iter()
        .map(|rollup| rollup.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Run one rollup by name against the database at `path`.
pub fn run_rollup(path: &Path, name: &str) -> Result<Vec<QueryRow>> {
    let Some(rollup) = rollup(name) else {
        return Err(Error::Memory(format!(
            "Unknown rollup '{}'. Available: {}",
            name,
            rollup_names()
        )));
    };
    query_readonly(path, rollup.sql)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn database(dir: &tempfile::TempDir) -> std::path::PathBuf {
        dir.path().join("rollups.db")
    }

    #[test]
    fn every_rollup_is_named_uniquely_and_bounded() {
        let mut names: Vec<&str> = ROLLUPS.iter().map(|rollup| rollup.name).collect();
        names.sort_unstable();
        let unique = names.len();
        names.dedup();
        assert_eq!(names.len(), unique, "rollup names must be unique");
        for rollup in ROLLUPS {
            let head = rollup
                .sql
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            assert!(
                head == "SELECT" || head == "WITH",
                "{} must be a single read statement",
                rollup.name
            );
            assert!(
                rollup.sql.contains("LIMIT"),
                "{} must bound its own result",
                rollup.name
            );
            assert!(
                !rollup.summary.is_empty(),
                "{} needs a summary",
                rollup.name
            );
        }
    }

    #[tokio::test]
    async fn every_rollup_runs_against_the_authoritative_schema() {
        // The schema gate: a rollup whose SQL drifts off a renamed or dropped
        // column fails here rather than in front of an operator asking a
        // question. An empty database is enough — the statements must compile
        // and execute, not merely parse.
        let dir = tempdir().unwrap();
        let path = database(&dir);
        let _memory = crate::Memory::load_persistent(&path).await.unwrap();
        for rollup in ROLLUPS {
            let rows = run_rollup(&path, rollup.name)
                .unwrap_or_else(|error| panic!("{} failed to run: {error}", rollup.name));
            if rollup.name == "diagnostics_schema" {
                assert!(rows
                    .iter()
                    .any(|row| row[0].1 == "agent_run_steps" && row[1].1 == "tool_results_json"));
                assert!(rows.iter().all(|row| row[0].1 != "provider_profiles"));
                continue;
            }
            assert!(
                rows.is_empty(),
                "{} returned rows from an empty store",
                rollup.name
            );
        }
    }

    #[tokio::test]
    async fn recent_failures_and_the_taxonomy_agree_with_what_happened() {
        // One clean run and one quota failure: the report must show the
        // failure only, and the taxonomy must file it under the cause the
        // error text names — the two answers an operator compares.
        let dir = tempdir().unwrap();
        let path = database(&dir);
        let _memory = crate::Memory::load_persistent(&path).await.unwrap();
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            connection
                .execute(
                    "INSERT INTO sessions (id, created_at, updated_at) \
                     VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                    [],
                )
                .unwrap();
            for (run, status, started, error) in [
                ("r1", "completed", "2026-01-01T00:00:01Z", None),
                (
                    "r2",
                    "llm_error",
                    "2026-01-01T00:00:02Z",
                    Some("subscription_sharing_usage_limit_exceeded"),
                ),
            ] {
                connection
                    .execute(
                        "INSERT INTO agent_runs \
                         (run_id, session_id, channel, model, status, started_at, error, thread_id) \
                         VALUES (?1, 's1', 'api', 'm', ?2, ?3, ?4, 't1')",
                        rusqlite::params![run, status, started, error],
                    )
                    .unwrap();
            }
        }

        let overview = run_rollup(&path, "session_overview").unwrap();
        assert_eq!(overview.len(), 1);
        assert_eq!(overview[0][0].1, "s1");
        assert_eq!(overview[0][3].1, "r2");

        let failures = run_rollup(&path, "recent_failures").unwrap();
        assert_eq!(failures.len(), 1, "only the failing run belongs here");
        assert_eq!(failures[0][0].0, "run_id");
        assert_eq!(failures[0][0].1, serde_json::Value::from("r2"));

        let taxonomy = run_rollup(&path, "failure_taxonomy").unwrap();
        assert_eq!(taxonomy.len(), 1);
        assert_eq!(taxonomy[0][0].0, "cause");
        assert_eq!(
            taxonomy[0][0].1,
            serde_json::Value::from("quota / usage limit")
        );
        assert_eq!(taxonomy[0][2].1, serde_json::Value::from(1));
    }

    #[tokio::test]
    async fn failure_rollups_exclude_live_and_cancelled_runs() {
        // M4: `recent_failures` and `failure_taxonomy` are failure reports, not
        // "anything non-success" reports. A live run (`running`, `blocked`) is
        // in flight, and a cancelled/interrupted run is an operator or host
        // event, not a model failure (runtime::analytics::is_failed_agent_run
        // draws the same line). Only genuine terminal failures belong here.
        let dir = tempdir().unwrap();
        let path = database(&dir);
        let _memory = crate::Memory::load_persistent(&path).await.unwrap();
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            connection
                .execute(
                    "INSERT INTO sessions (id, created_at, updated_at) \
                     VALUES ('s1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                    [],
                )
                .unwrap();
            for (run, status, started, error) in [
                ("live", "running", "2026-01-01T00:00:01Z", None),
                ("blocked", "blocked", "2026-01-01T00:00:02Z", None),
                ("ok", "completed", "2026-01-01T00:00:03Z", None),
                ("ok2", "succeeded", "2026-01-01T00:00:04Z", None),
                ("cancel", "cancelled", "2026-01-01T00:00:05Z", None),
                ("stop", "interrupted", "2026-01-01T00:00:06Z", None),
                (
                    "bad",
                    "llm_error",
                    "2026-01-01T00:00:07Z",
                    Some("provider 429"),
                ),
            ] {
                connection
                    .execute(
                        "INSERT INTO agent_runs \
                         (run_id, session_id, channel, model, status, started_at, error, thread_id) \
                         VALUES (?1, 's1', 'api', 'm', ?2, ?3, ?4, 't1')",
                        rusqlite::params![run, status, started, error],
                    )
                    .unwrap();
            }
        }
        let failures = run_rollup(&path, "recent_failures").unwrap();
        let ids: Vec<_> = failures
            .iter()
            .map(|row| row[0].1.as_str().unwrap_or("").to_string())
            .collect();
        assert_eq!(ids, vec!["bad"], "only genuine failures belong here");
        let taxonomy = run_rollup(&path, "failure_taxonomy").unwrap();
        assert_eq!(taxonomy.len(), 1);
        assert_eq!(taxonomy[0][0].1, serde_json::Value::from("rate limited"));
        assert_eq!(taxonomy[0][2].1, serde_json::Value::from(1));
    }

    #[tokio::test]
    async fn an_unknown_rollup_lists_the_real_ones() {
        let dir = tempdir().unwrap();
        let path = database(&dir);
        let _memory = crate::Memory::load_persistent(&path).await.unwrap();
        let error = run_rollup(&path, "not_a_rollup").unwrap_err().to_string();
        assert!(error.contains("Unknown rollup"), "{error}");
        for rollup in ROLLUPS {
            assert!(
                error.contains(rollup.name),
                "{error} must name {}",
                rollup.name
            );
        }
    }
}
