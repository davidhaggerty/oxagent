use super::*;
use std::borrow::Cow;

const SQLITE_QUERY_FILES: &[&str] = &[
    include_str!("../sql/queries/00_connection.sql"),
    include_str!("../sql/queries/10_sessions_messages.sql"),
    include_str!("../sql/queries/30_agent_runs.sql"),
    include_str!("../sql/queries/35_context_checkpoints.sql"),
    include_str!("../sql/queries/40_flight_receipts.sql"),
    include_str!("../sql/queries/50_benchmarks.sql"),
    include_str!("../sql/queries/55_providers.sql"),
    include_str!("../sql/queries/58_swarm_presets.sql"),
    include_str!("../sql/queries/60_worker_state.sql"),
    include_str!("../sql/queries/65_swarm_runs.sql"),
    include_str!("../sql/queries/66_router_runs.sql"),
    include_str!("../sql/queries/70_prompt_assets.sql"),
    include_str!("../sql/queries/75_recovery_profiles.sql"),
    include_str!("../sql/queries/80_tests.sql"),
    include_str!("../sql/queries/85_skill_overrides.sql"),
    include_str!("../sql/queries/86_feedback.sql"),
    include_str!("../sql/queries/87_prompt_drafts.sql"),
    include_str!("../sql/queries/88_canvas_tabs.sql"),
    include_str!("../sql/queries/90_usage_stats.sql"),
    include_str!("../sql/queries/91_retention.sql"),
    include_str!("../sql/queries/92_session_goals.sql"),
    include_str!("../sql/queries/95_devices.sql"),
    include_str!("../sql/queries/96_push_subscriptions.sql"),
];

/// The `-- name: <key>` marker that delimits a named SQL block.
const SQL_NAME_PREFIX: &str = "-- name: ";

/// Lazily-built index of every named SQL block, parsed once from the
/// `include_str!`'d query files and reused for the lifetime of the process.
/// Each entry points directly into static storage, so the common no-variable
/// lookup avoids any heap allocation.
static SQL_BLOCKS: std::sync::OnceLock<HashMap<&'static str, &'static str>> =
    std::sync::OnceLock::new();

fn sql_blocks() -> &'static HashMap<&'static str, &'static str> {
    SQL_BLOCKS.get_or_init(|| parse_sql_blocks(SQLITE_QUERY_FILES))
}

fn parse_sql_blocks(files: &[&'static str]) -> HashMap<&'static str, &'static str> {
    let mut map = HashMap::new();
    for file in files {
        let mut search_from = 0;
        while let Some(prefix_start) = file[search_from..].find(SQL_NAME_PREFIX) {
            let prefix_start = search_from + prefix_start;
            let name_start = prefix_start + SQL_NAME_PREFIX.len();
            let name_end = file[name_start..]
                .find('\n')
                .map(|offset| name_start + offset)
                .unwrap_or_else(|| file.len());
            let name = file[name_start..name_end].trim();

            // The statement body runs from the line after the name marker
            // up to the next `-- name:` marker (or end of file).
            let body_start = name_end + 1;
            let body_end = file[body_start..]
                .find("\n-- name: ")
                .map(|offset| body_start + offset)
                .unwrap_or_else(|| file.len());
            let body = file[body_start..body_end].trim();
            map.insert(name, body);
            search_from = body_end;
        }
    }
    map
}

/// Look up a named SQL block with no variable substitution. This is the hot
/// path: it returns a `&'static str` into the compiled query text and performs
/// zero allocation.
fn sql_str(name: &str) -> &'static str {
    sql_blocks()
        .get(name)
        .copied()
        .unwrap_or_else(|| panic!("missing SQL block: {name}"))
}

/// Look up a named SQL block and substitute `{var}` placeholders. The common
/// no-variable path (`&[]`) returns [`Cow::Borrowed`] over the static query
/// text and performs zero allocation; only a non-empty `vars` triggers the
/// `String` owned-variant allocation.
///
/// All call sites use `&sql(...)` to hand the result to rusqlite as `&str`.
/// `Cow` derefs to `&str` in both variants, so this needs no caller changes
/// while still eliminating the per-call `to_string()` on the hot path.
///
/// # Security
///
/// `{var}` substitution is raw `str::replace` — NOT SQL-aware escaping. It
/// exists solely for test helpers that interpolate static identifiers (table
/// names, `PRAGMA` arguments). **Never pass user-influenced values through
/// `vars`**: that would be a direct SQL injection vector. Use rusqlite's
/// parameterized `?`/`?N` placeholders (as every production call site does)
/// for any value that originates outside the program. The debug-only lint
/// below panics if a var value looks like it contains SQL metacharacters, to
/// catch accidental misuse early. See AUDIT_REPORT.md [P3] sql() latent injection.
pub(crate) fn sql(name: &str, vars: &[(&str, &str)]) -> Cow<'static, str> {
    let text = sql_str(name);
    if vars.is_empty() {
        return Cow::Borrowed(text);
    }
    #[cfg(debug_assertions)]
    {
        for (key, value) in vars {
            if value
                .chars()
                .any(|c| matches!(c, ';' | '\'' | '"' | '-' | '/' | '*' | '\\'))
            {
                panic!(
                    "sql() var {{{key}}} contains SQL metacharacters ({value:?}); \
                     use parameterized ? placeholders for non-static values"
                );
            }
        }
    }
    let mut text = text.to_string();
    for (key, value) in vars {
        text = text.replace(&format!("{{{key}}}"), value);
    }
    Cow::Owned(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_sql_blocks_handles_lf_and_crlf_line_endings() {
        let lf: &[&'static str] = &["-- name: first\nSELECT 1;\n-- name: second\nSELECT 2;\n"];
        let crlf: &[&'static str] =
            &["-- name: first\r\nSELECT 1;\r\n-- name: second\r\nSELECT 2;\r\n"];

        for files in [lf, crlf] {
            let blocks = parse_sql_blocks(files);
            assert_eq!(blocks.get("first"), Some(&"SELECT 1;"));
            assert_eq!(blocks.get("second"), Some(&"SELECT 2;"));
        }
    }
}
