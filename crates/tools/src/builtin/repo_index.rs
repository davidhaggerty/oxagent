//! `repo_context` / `repo_symbols` / `repo_map` — the native repository-index
//! tool family.
//!
//! Three read-only tools over an incremental SQLite/FTS5 index of the
//! session's git workspace, stored at `<workspace>/.oxagent/repo-index.sqlite3`.
//! The corpus is whatever `git ls-files` reports for that workspace; every
//! query refreshes the changed files first (a burst of calls in one turn
//! shares one walk, see [`REFRESH_DEBOUNCE`]), so a hit is never stale.
//!
//! Output is pressure-reactive: the runner stamps the live context-pressure
//! tier on [`ToolContext::context_pressure`], and the family scales its row
//! count, excerpt window, and whether it returns content bodies at all. Every
//! response names the tier it used, so a scaled-down answer is auditable.
//!
//! Two invariants the rest of the design leans on:
//!
//! - Candidate retrieval for `repo_context` goes through exactly one internal
//!   function ([`RepoIndex::context`]); a second ranking stage would plug in
//!   there rather than beside it.
//! - The refresh writes per file as delete-then-insert inside one transaction,
//!   so new tables attach additively without a rewrite.

use super::*;
use rusqlite::{params, Connection};
use shared::compaction::ContextPressure;
use shared::error::{Error, Result};
use shared::types::ToolResult;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// Index schema version, stored in the index file's `user_version`. Bump it
/// when the tables change; a mismatch drops and rebuilds rather than trying to
/// migrate a derived artifact.
const INDEX_SCHEMA_VERSION: i64 = 1;

/// Files above this size are not indexed — a 1 MB blob is never worth a chunk.
const MAX_FILE_BYTES: u64 = 1_000_000;

/// Chunking: a new window every [`CHUNK_STEP`] lines, each spanning
/// [`CHUNK_SPAN`]. The overlap keeps a definition straddling a boundary
/// findable from either side.
const CHUNK_STEP: usize = 50;
const CHUNK_SPAN: usize = 60;

/// Folded query terms are capped so a sentence-length query cannot widen the
/// FTS match into noise.
const MAX_QUERY_TERMS: usize = 12;

/// At most this many hits from one file survive ranking — a single large file
/// must not crowd out the rest of the repo.
const PER_FILE_CAP: usize = 2;

/// The FTS query overfetches by this factor (floored at 20 rows) before the
/// per-file cap and the limit trim the list, so trimming never discards rows
/// that would have survived.
const OVERFETCH_FACTOR: usize = 5;

/// A refresh that finished this recently is reused: one turn's burst of calls
/// shares a single walk. The index is still correct — the next call past the
/// window re-reads everything that changed.
const REFRESH_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(2);

/// Directory holding the index, relative to the workspace.
const INDEX_DIR: &str = ".oxagent";
const INDEX_FILE: &str = "repo-index.sqlite3";

/// The `grep` result's one-line pointer into this index. Best effort by
/// contract: strictly read-only on the derived index file — no open, no
/// refresh, no schema repair — so a missing or stale index is simply no
/// hint, and a grep never pays a cold-build cost for one.
pub(super) fn exact_symbol_hint(workspace: &Path, query: &str) -> Option<String> {
    if !is_identifier_shaped(query) {
        return None;
    }
    let index_file = workspace.join(INDEX_DIR).join(INDEX_FILE);
    if !index_file.is_file() {
        return None;
    }
    let connection = rusqlite::Connection::open_with_flags(
        &index_file,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()?;
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .ok()?;
    if version != INDEX_SCHEMA_VERSION {
        return None;
    }
    connection
        .query_row(
            "SELECT path, name, line FROM symbols
             WHERE name = ?1 COLLATE NOCASE
             ORDER BY path, line
             LIMIT 1",
            params![query],
            |row| {
                Ok(format!(
                    "repo_context: `{}` — {}:{}",
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(2)?
                ))
            },
        )
        .ok()
}

/// One code identifier — the only query shape the index can answer with
/// high confidence. Regex fragments, paths, and prose stay hint-free: a
/// wrong pointer is worse than no pointer.
fn is_identifier_shaped(query: &str) -> bool {
    (3..=64).contains(&query.chars().count())
        && query.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && query
            .chars()
            .all(|c: char| c.is_ascii_alphanumeric() || c == '_')
}

/// Source extensions that carry retrievable code or prose.
const SOURCE_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "css", "go", "h", "hpp", "html", "java", "js", "jsx", "json", "md", "proto",
    "py", "rs", "sh", "sql", "swift", "toml", "ts", "tsx", "yaml", "yml",
];

/// Extensionless (or conventionally named) files worth indexing.
const SPECIAL_FILES: &[&str] = &[
    "AGENTS.md",
    "Cargo.lock",
    "Cargo.toml",
    "Makefile",
    "README.md",
];

/// Query words that match everything and locate nothing.
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "code", "does", "for", "from", "how", "in", "is", "it", "of", "on",
    "the", "this", "to", "where", "with",
];

/// The three tool names, shared with the runner's per-session surface gate.
pub const REPO_INDEX_TOOLS: &[&str] = &["repo_context", "repo_symbols", "repo_map"];

/// Per-language definition patterns, applied in order; the first match on a
/// line wins. `js` holds the JS/TS/JSX/TSX family (its type annotations never
/// reach the definition line).
type SymbolPatterns = &'static [&'static str];

const RUST_PATTERNS: SymbolPatterns = &[
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(fn|struct|enum|trait|type|const|static|mod)\s+([A-Za-z_][A-Za-z0-9_]*)",
    r"^\s*macro_rules!\s+([A-Za-z_][A-Za-z0-9_]*)",
    r"^\s*impl(?:<[^>]*>)?\s+(?:[^\s]+\s+for\s+)?([A-Za-z_][A-Za-z0-9_:]*)",
];
const PYTHON_PATTERNS: SymbolPatterns =
    &[r"^\s*(async\s+def|def|class)\s+([A-Za-z_][A-Za-z0-9_]*)"];
const JS_PATTERNS: SymbolPatterns = &[
    r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?(function|class)\s+([A-Za-z_$][A-Za-z0-9_$]*)",
    r"^\s*(?:export\s+)?(const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=",
];
const SQL_PATTERNS: SymbolPatterns = &[r"^\s*--\s*name:\s*([A-Za-z_][A-Za-z0-9_.-]*)"];
const MARKDOWN_PATTERNS: SymbolPatterns = &[r"^(#{1,4})\s+(.+?)\s*$"];
const TOML_PATTERNS: SymbolPatterns = &[r"^\s*(\[\[?)\s*([^\]]+)\]\]?\s*$"];

/// Compiled once: the patterns are constant and the crate is otherwise
/// single-threaded at module scope.
fn patterns_for(language: &str) -> &'static [regex::Regex] {
    static COMPILED: LazyLock<HashMap<&'static str, Vec<regex::Regex>>> = LazyLock::new(|| {
        let mut compiled = HashMap::new();
        for (language, sources) in [
            ("rs", RUST_PATTERNS),
            ("py", PYTHON_PATTERNS),
            ("js", JS_PATTERNS),
            ("sql", SQL_PATTERNS),
            ("md", MARKDOWN_PATTERNS),
            ("toml", TOML_PATTERNS),
        ] {
            let patterns = sources
                .iter()
                .map(|source| regex::Regex::new(source).expect("constant symbol pattern compiles"))
                .collect();
            compiled.insert(language, patterns);
        }
        compiled
    });
    COMPILED.get(language).map(Vec::as_slice).unwrap_or(&[])
}

/// The index's language key: the lowercased extension, else the file name
/// (`Makefile`, `README`).
fn language_for(path: &Path) -> String {
    path.extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .filter(|extension| !extension.is_empty())
        .unwrap_or_else(|| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        })
}

/// One definition line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Symbol {
    name: String,
    kind: String,
    line: usize,
}

/// Definitions in `lines`, in file order. The SQL `-- name:` marker, markdown
/// headings, and TOML tables are indexed here because no generic tool names
/// them — a query row without a name is a query with no home.
fn extract_symbols(language: &str, lines: &[&str]) -> Vec<Symbol> {
    // The JS family shares one pattern set.
    let key = match language {
        "jsx" | "ts" | "tsx" => "js",
        other => other,
    };
    let patterns = patterns_for(key);
    let mut symbols = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        for pattern in patterns {
            let Some(captures) = pattern.captures(line) else {
                continue;
            };
            let groups: Vec<String> = captures
                .iter()
                .map(|group| match group {
                    Some(matched) => matched.as_str().to_string(),
                    None => String::new(),
                })
                .collect();
            let name = groups
                .last()
                .cloned()
                .unwrap_or_default()
                .trim()
                .to_string();
            let kind = if language == "rs" && line.trim_start().starts_with("impl") {
                "impl".to_string()
            } else if language == "md" {
                format!("heading-{}", groups[0].chars().count())
            } else if language == "toml" {
                "table".to_string()
            } else if language == "sql" {
                "query".to_string()
            } else if groups.len() == 1 {
                "symbol".to_string()
            } else {
                groups[groups.len() - 2].trim().to_string()
            };
            symbols.push(Symbol {
                name,
                kind,
                line: index + 1,
            });
            break;
        }
    }
    symbols
}

/// Split an identifier-ish token into its parts the way a reader does:
/// `persist_benchmarkProgress` → `persist`, `benchmark`, `progress`, plus the
/// whole token itself (which the index also stores).
fn camel_parts(token: &str) -> Vec<String> {
    let characters: Vec<char> = token.chars().collect();
    let mut parts = Vec::new();
    let mut index = 0;
    while index < characters.len() {
        // Tokens come from the `[A-Za-z_][A-Za-z0-9_]*` pattern, so one can
        // open with underscores (`__init__`). A character that belongs to no
        // part is skipped — and skipping is what guarantees this loop always
        // advances.
        if !characters[index].is_ascii_alphanumeric() {
            index += 1;
            continue;
        }
        let start = index;
        if characters[index].is_ascii_digit() {
            while index < characters.len() && characters[index].is_ascii_digit() {
                index += 1;
            }
            parts.push(characters[start..index].iter().collect());
            continue;
        }
        // `[A-Z]?[a-z]+` — the optional capital only belongs to the word when
        // at least one lowercase follows it; otherwise rewind and let the
        // uppercase-run branch below take the whole run (`HTTPServer` must
        // split as `HTTP` + `Server`, not `H` + `TTP` + `Server`).
        let word_start = index;
        if characters[index].is_ascii_uppercase() {
            index += 1;
        }
        let lowercase_start = index;
        while index < characters.len() && characters[index].is_ascii_lowercase() {
            index += 1;
        }
        if index > lowercase_start {
            parts.push(characters[word_start..index].iter().collect());
            continue;
        }
        index = word_start;
        // `[A-Z]+` not followed by a lowercase word — a trailing capital that
        // starts the next word is split off (`HTTPServer` → `HTTP`, `Server`).
        let run_start = index;
        while index < characters.len() && characters[index].is_ascii_uppercase() {
            index += 1;
        }
        let run_end = index;
        if index < characters.len() && characters[index].is_ascii_lowercase() {
            parts.push(characters[run_start..index - 1].iter().collect());
            index -= 1;
        } else {
            parts.push(characters[run_start..run_end].iter().collect());
        }
    }
    parts
}

/// Fold a natural-language query into index terms: the token itself, its
/// snake pieces, its camel pieces, lowercased, stop words dropped, capped.
fn query_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let token_pattern =
        regex::Regex::new(r"[A-Za-z_][A-Za-z0-9_]{1,}").expect("token pattern compiles");
    for token in token_pattern.find_iter(query) {
        let token = token.as_str();
        let mut parts = vec![token.to_string()];
        parts.extend(
            token
                .split('_')
                .filter(|piece| piece.chars().count() > 1)
                .map(str::to_string),
        );
        parts.extend(camel_parts(token));
        for part in parts {
            let folded = part.to_lowercase();
            // An empty piece (a trailing underscore, say) carries no signal and
            // would only widen the FTS phrase list.
            if folded.is_empty() || STOP_WORDS.contains(&folded.as_str()) || terms.contains(&folded)
            {
                continue;
            }
            terms.push(folded);
        }
    }
    terms.truncate(MAX_QUERY_TERMS);
    terms
}

/// Normalize a caller-supplied scope to a repo-relative prefix. A scope that
/// escapes the repository is rejected rather than clamped.
fn normalize_scope(path: &str) -> Result<Option<String>> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let candidate = Path::new(trimmed);
    // `has_root` catches a root-relative `/etc` that `is_absolute` misses on
    // Windows (no drive prefix), and `Prefix` a drive-relative `C:src`.
    if candidate.has_root()
        || candidate.components().any(|component| {
            matches!(component, std::path::Component::Prefix(_)) || component.as_os_str() == ".."
        })
    {
        return Err(Error::Tool(
            "path scope must stay within the repository (no absolute path, no '..')".to_string(),
        ));
    }
    let normalized = candidate
        .components()
        .map(|component| component.as_os_str().to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join("/");
    let normalized = normalized.trim_start_matches("./").trim_end_matches('/');
    Ok((normalized != "." && !normalized.is_empty()).then(|| normalized.to_string()))
}

/// What one refresh pass saw, reported back with every query so the model can
/// tell a genuinely empty result from an unindexed repo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RefreshCounters {
    files: usize,
    changed: usize,
    removed: usize,
}

impl RefreshCounters {
    fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "files": self.files,
            "changed": self.changed,
            "removed": self.removed,
        })
    }
}

/// One workspace's open index. Held per workspace in the process-wide
/// [`HANDLES`] map; every call takes the handle's lock, so concurrent sessions
/// on one workspace serialize on SQLite's `busy_timeout` rather than racing.
struct RepoIndex {
    workspace: PathBuf,
    connection: Connection,
    last_refresh: Option<std::time::Instant>,
    last_counters: RefreshCounters,
}

impl RepoIndex {
    /// Open (or create) the workspace's index, applying the schema guard.
    fn open(workspace: &Path) -> Result<Self> {
        let index_dir = workspace.join(INDEX_DIR);
        let created = !index_dir.exists();
        std::fs::create_dir_all(&index_dir)
            .map_err(|error| Error::Io(format!("create {index_dir:?}: {error}")))?;
        if created {
            // A foreign repo would otherwise show `.oxagent/` as untracked in
            // `git status` forever. `.git/info/exclude` is local-only and never
            // committed, and the append is idempotent.
            exclude_index_dir(workspace);
        }
        let connection = Connection::open(index_dir.join(INDEX_FILE)).map_err(sqlite_error)?;
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .map_err(sqlite_error)?;
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = NORMAL;",
            )
            .map_err(sqlite_error)?;
        let current: i64 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap_or(0);
        if current != INDEX_SCHEMA_VERSION {
            // A derived artifact: rebuilding is cheaper and safer than
            // migrating it.
            connection
                .execute_batch(
                    "DROP TABLE IF EXISTS chunks_fts;
                     DROP TABLE IF EXISTS chunks;
                     DROP TABLE IF EXISTS symbols;
                     DROP TABLE IF EXISTS files;",
                )
                .map_err(sqlite_error)?;
        }
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS files (
                    path TEXT PRIMARY KEY,
                    language TEXT NOT NULL,
                    size INTEGER NOT NULL,
                    mtime_ns INTEGER NOT NULL,
                    line_count INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS chunks (
                    id INTEGER PRIMARY KEY,
                    path TEXT NOT NULL,
                    start_line INTEGER NOT NULL,
                    end_line INTEGER NOT NULL,
                    symbol TEXT NOT NULL,
                    content TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS symbols (
                    path TEXT NOT NULL,
                    name TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    line INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS symbols_name ON symbols(name COLLATE NOCASE);
                CREATE INDEX IF NOT EXISTS symbols_path ON symbols(path);
                CREATE INDEX IF NOT EXISTS chunks_path ON chunks(path);
                CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5(
                    path, symbol, content, tokenize = 'unicode61'
                );",
            )
            .map_err(sqlite_error)?;
        connection
            .pragma_update(None, "user_version", INDEX_SCHEMA_VERSION)
            .map_err(sqlite_error)?;
        Ok(Self {
            workspace: workspace.to_path_buf(),
            connection,
            last_refresh: None,
            last_counters: RefreshCounters::default(),
        })
    }

    /// Every indexable file in the workspace, keyed by repo-relative path.
    fn repository_files(&self) -> Result<HashMap<String, PathBuf>> {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.workspace)
            .args([
                "ls-files",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ])
            .output()
            .map_err(|error| Error::Tool(format!("git ls-files failed to start: {error}")))?;
        if !output.status.success() {
            return Err(Error::Tool(format!(
                "git ls-files failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let mut files = HashMap::new();
        for entry in output.stdout.split(|byte| *byte == 0) {
            if entry.is_empty() {
                continue;
            }
            let Ok(relative) = std::str::from_utf8(entry) else {
                continue;
            };
            let path = self.workspace.join(relative);
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            // Symlinks and directories are skipped: the corpus is real files.
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                continue;
            }
            if is_index_dir_entry(relative) || !is_indexable(&path, relative) {
                continue;
            }
            if metadata.len() > MAX_FILE_BYTES {
                continue;
            }
            files.insert(relative.to_string(), path);
        }
        Ok(files)
    }

    /// Bring the index up to date, or reuse a recent pass. Cheap on a quiet
    /// repo: `git ls-files` plus one `stat` per tracked file.
    fn refresh(&mut self, force: bool) -> Result<RefreshCounters> {
        if !force
            && self
                .last_refresh
                .is_some_and(|at| at.elapsed() < REFRESH_DEBOUNCE)
        {
            // A reused walk reports the corpus size it last saw and zero
            // changes: nothing was re-read, so claiming the previous pass's
            // delta here would be a lie about this call.
            return Ok(RefreshCounters {
                files: self.last_counters.files,
                changed: 0,
                removed: 0,
            });
        }
        let files = self.repository_files()?;
        let mut known: HashMap<String, (i64, i64)> = HashMap::new();
        {
            let mut statement = self
                .connection
                .prepare("SELECT path, size, mtime_ns FROM files")
                .map_err(sqlite_error)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        (row.get::<_, i64>(1)?, row.get::<_, i64>(2)?),
                    ))
                })
                .map_err(sqlite_error)?;
            for row in rows {
                let (path, stamp) = row.map_err(sqlite_error)?;
                known.insert(path, stamp);
            }
        }
        let mut changed: Vec<String> = Vec::new();
        let mut stamps: HashMap<String, (i64, i64)> = HashMap::new();
        let mut removed: Vec<String> = known
            .keys()
            .filter(|path| !files.contains_key(*path))
            .cloned()
            .collect();
        for (relative, path) in &files {
            let Ok(metadata) = std::fs::metadata(path) else {
                removed.push(relative.clone());
                continue;
            };
            let stamp = (metadata.len() as i64, mtime_nanos(&metadata));
            if known.get(relative) != Some(&stamp) {
                changed.push(relative.clone());
                stamps.insert(relative.clone(), stamp);
            }
        }
        removed.retain(|path| !changed.contains(path));

        let transaction = self.connection.transaction().map_err(sqlite_error)?;
        for relative in &removed {
            delete_file(&transaction, relative).map_err(sqlite_error)?;
        }
        for relative in &changed {
            let Some(path) = files.get(relative) else {
                continue;
            };
            let Some(stamp) = stamps.get(relative) else {
                continue;
            };
            index_file(&transaction, relative, path, stamp.0, stamp.1).map_err(sqlite_error)?;
        }
        transaction.commit().map_err(sqlite_error)?;

        self.last_counters = RefreshCounters {
            files: files.len(),
            changed: changed.len(),
            removed: removed.len(),
        };
        self.last_refresh = Some(std::time::Instant::now());
        Ok(self.last_counters)
    }

    /// Ranked implementation locations for `query`. The one retrieval seam:
    /// every context answer passes through here.
    fn context(
        &mut self,
        query: &str,
        scope: Option<&str>,
        limit: usize,
        rows: &Limits,
        compact: bool,
    ) -> Result<serde_json::Value> {
        let refresh = self.refresh(false)?;
        let terms = query_terms(query);
        if terms.is_empty() {
            return Err(Error::Tool(
                "query must contain a meaningful identifier or keyword".to_string(),
            ));
        }
        let scope = normalize_scope(scope.unwrap_or_default())?;
        let overfetch = (limit * OVERFETCH_FACTOR).max(20);
        let match_query = terms
            .iter()
            .map(|term| format!("\"{term}\""))
            .collect::<Vec<_>>()
            .join(" OR ");
        // One statement for both scoped and unscoped calls: an empty scope
        // prefix makes the path clause vacuous, so there is no second query
        // shape to keep in step with this one.
        let mut statement = self
            .connection
            .prepare(
                "SELECT c.path, c.start_line, c.content, c.symbol,
                        bm25(chunks_fts, 5.0, 8.0, 1.0) AS score
                 FROM chunks_fts
                 JOIN chunks c ON c.id = chunks_fts.rowid
                 WHERE chunks_fts MATCH ?1
                   AND (?2 = '' OR c.path = ?2 OR c.path LIKE ?3)
                 ORDER BY score
                 LIMIT ?4",
            )
            .map_err(sqlite_error)?;
        let scope = scope.unwrap_or_default();
        let rows_iter = statement
            .query_map(
                params![match_query, scope, format!("{scope}/%"), overfetch as i64],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, f64>(4)?,
                    ))
                },
            )
            .map_err(sqlite_error)?;

        let mut per_file: HashMap<String, usize> = HashMap::new();
        let mut matches = Vec::new();
        for row in rows_iter {
            let (path, chunk_start, content, chunk_symbol, score) = row.map_err(sqlite_error)?;
            if per_file.get(&path).copied().unwrap_or(0) >= PER_FILE_CAP {
                continue;
            }
            let (start_line, end_line, excerpt) =
                excerpt(&content, chunk_start as usize, &terms, rows);
            // The chunk's own symbol is the coarse attribution; the nearest
            // definition above the excerpt is the precise one.
            let symbol = self
                .nearest_symbol(&path, start_line)
                .filter(|name| !name.is_empty())
                .unwrap_or(chunk_symbol);
            let mut entry = serde_json::Map::new();
            entry.insert("path".to_string(), serde_json::json!(path));
            entry.insert(
                "symbol".to_string(),
                serde_json::json!((!symbol.is_empty()).then_some(symbol)),
            );
            entry.insert("start_line".to_string(), serde_json::json!(start_line));
            entry.insert("end_line".to_string(), serde_json::json!(end_line));
            entry.insert(
                "score".to_string(),
                serde_json::json!((score * 10_000.0).round() / 10_000.0),
            );
            if rows.bodies && !compact {
                entry.insert("content".to_string(), serde_json::json!(excerpt));
            }
            matches.push(serde_json::Value::Object(entry));
            *per_file.entry(path).or_insert(0) += 1;
            if matches.len() >= limit {
                break;
            }
        }
        Ok(serde_json::json!({
            "query": query,
            "terms": terms,
            "refresh": refresh.to_json(),
            "matches": matches,
        }))
    }

    /// Definitions whose name matches `query`, exact case-insensitive first.
    fn symbols(
        &mut self,
        query: &str,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<serde_json::Value> {
        let refresh = self.refresh(false)?;
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(Error::Tool("query cannot be empty".to_string()));
        }
        let scope = normalize_scope(scope.unwrap_or_default())?;
        let pattern = format!("%{trimmed}%");
        let mut statement = self
            .connection
            .prepare(
                "SELECT path, name, kind, line FROM symbols
                 WHERE (name = ?1 COLLATE NOCASE OR name LIKE ?2 COLLATE NOCASE)
                   AND (?3 = '' OR path = ?3 OR path LIKE ?4)
                 ORDER BY CASE WHEN name = ?1 COLLATE NOCASE THEN 0 ELSE 1 END,
                          length(name), path, line
                 LIMIT ?5",
            )
            .map_err(sqlite_error)?;
        let scope = scope.unwrap_or_default();
        let rows = statement
            .query_map(
                params![trimmed, pattern, scope, format!("{scope}/%"), limit as i64],
                |row| {
                    Ok(serde_json::json!({
                        "path": row.get::<_, String>(0)?,
                        "name": row.get::<_, String>(1)?,
                        "kind": row.get::<_, String>(2)?,
                        "line": row.get::<_, i64>(3)?,
                    }))
                },
            )
            .map_err(sqlite_error)?;
        let mut matches = Vec::new();
        for row in rows {
            matches.push(row.map_err(sqlite_error)?);
        }
        Ok(serde_json::json!({
            "query": query,
            "refresh": refresh.to_json(),
            "matches": matches,
        }))
    }

    /// The file-level overview: language, size, and top symbols per file.
    fn map(&mut self, scope: Option<&str>, limit: usize) -> Result<serde_json::Value> {
        let refresh = self.refresh(false)?;
        let scope = normalize_scope(scope.unwrap_or_default())?;
        let mut statement = self
            .connection
            .prepare(
                "SELECT f.path, f.language, f.line_count,
                        (SELECT group_concat(s.name, char(10)) FROM symbols s
                         WHERE s.path = f.path) AS names
                 FROM files f
                 WHERE (?1 = '' OR f.path = ?1 OR f.path LIKE ?2)
                 ORDER BY f.path
                 LIMIT ?3",
            )
            .map_err(sqlite_error)?;
        let reported = scope.clone().unwrap_or_else(|| ".".to_string());
        let scope = scope.unwrap_or_default();
        let rows = statement
            .query_map(params![scope, format!("{scope}/%"), limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(sqlite_error)?;
        let mut files = Vec::new();
        for row in rows {
            let (path, language, lines, names) = row.map_err(sqlite_error)?;
            let symbols: Vec<String> = names
                .unwrap_or_default()
                .lines()
                .filter(|name| !name.is_empty())
                .take(10)
                .map(str::to_string)
                .collect();
            files.push(serde_json::json!({
                "path": path,
                "language": language,
                "lines": lines,
                "symbols": symbols,
            }));
        }
        Ok(serde_json::json!({
            "path": reported,
            "refresh": refresh.to_json(),
            "files": files,
        }))
    }

    /// The nearest definition at or above `line`, or an empty string.
    fn nearest_symbol(&self, path: &str, line: usize) -> Option<String> {
        self.connection
            .query_row(
                "SELECT name FROM symbols WHERE path = ?1 AND line <= ?2
                 ORDER BY line DESC LIMIT 1",
                params![path, line as i64],
                |row| row.get::<_, String>(0),
            )
            .ok()
    }
}

/// The mtime the `files` table compares against. Nanoseconds where the
/// platform offers them; a missing value collapses to zero, which only costs
/// one re-read.
fn mtime_nanos(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|delta| delta.as_nanos() as i64)
        .unwrap_or(0)
}

/// The index never indexes itself.
fn is_index_dir_entry(relative: &str) -> bool {
    relative == INDEX_DIR
        || relative.starts_with(&format!("{INDEX_DIR}/"))
        || relative.starts_with(".git/")
}

fn is_indexable(path: &Path, relative: &str) -> bool {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if SOURCE_EXTENSIONS.contains(&extension.as_str()) {
        return true;
    }
    Path::new(relative)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| SPECIAL_FILES.contains(&name))
}

/// Best-effort local-only ignore of the index directory. A repo that already
/// ignores it (committed `.gitignore`, or a second call) is left untouched.
fn exclude_index_dir(workspace: &Path) {
    let Ok(git_dir) = resolve_git_dir(workspace) else {
        return;
    };
    let exclude = git_dir.join("info").join("exclude");
    let already = std::fs::read_to_string(&exclude)
        .map(|contents| {
            contents
                .lines()
                .any(|line| line.trim().trim_end_matches('/') == INDEX_DIR)
        })
        .unwrap_or(false);
    if already {
        return;
    }
    let (needs_newline, prefix) = match std::fs::read_to_string(&exclude) {
        Ok(contents) => (!contents.is_empty() && !contents.ends_with('\n'), contents),
        Err(_) => (false, String::new()),
    };
    if std::fs::create_dir_all(git_dir.join("info")).is_err() {
        return;
    }
    let mut addition = String::new();
    if needs_newline {
        addition.push('\n');
    }
    // OxAgent writes into the operator's own repo-adjacent file; name the
    // writer so an unexplained line is traceable.
    addition.push_str(&format!("{INDEX_DIR}/  # oxagent repo-index\n"));
    let _ = std::fs::write(&exclude, format!("{prefix}{addition}"));
}

/// The real `.git` directory — a worktree's `.git` is a file pointing at the
/// parent repo's `worktrees/<name>` dir.
fn resolve_git_dir(workspace: &Path) -> std::result::Result<PathBuf, ()> {
    let git = workspace.join(".git");
    if git.is_dir() {
        return Ok(git);
    }
    let pointer = std::fs::read_to_string(&git).map_err(|_| ())?;
    let target = pointer
        .strip_prefix("gitdir:")
        .ok_or(())?
        .trim()
        .to_string();
    let target = Path::new(&target);
    Ok(if target.is_absolute() {
        target.to_path_buf()
    } else {
        workspace.join(target)
    })
}

/// Drop every row belonging to one file, FTS rows included (an FTS5 table
/// keyed on the chunk rowid is not cascaded by SQLite).
fn delete_file(connection: &Connection, relative: &str) -> rusqlite::Result<()> {
    connection.execute(
        "DELETE FROM chunks_fts WHERE rowid IN (SELECT id FROM chunks WHERE path = ?1)",
        params![relative],
    )?;
    connection.execute("DELETE FROM symbols WHERE path = ?1", params![relative])?;
    connection.execute("DELETE FROM chunks WHERE path = ?1", params![relative])?;
    connection.execute("DELETE FROM files WHERE path = ?1", params![relative])?;
    Ok(())
}

/// Read one file and write its rows. A non-UTF-8 file is skipped entirely —
/// partial decoding would index bytes the model can never be shown.
fn index_file(
    connection: &Connection,
    relative: &str,
    path: &Path,
    size: i64,
    mtime_ns: i64,
) -> rusqlite::Result<()> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(());
    };
    let Ok(content) = String::from_utf8(bytes) else {
        return Ok(());
    };
    delete_file(connection, relative)?;
    let lines: Vec<&str> = content.lines().collect();
    let language = language_for(path);
    let symbols = extract_symbols(&language, &lines);
    connection.execute(
        "INSERT INTO files(path, language, size, mtime_ns, line_count)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![relative, language, size, mtime_ns, lines.len() as i64],
    )?;
    {
        let mut statement = connection
            .prepare("INSERT INTO symbols(path, name, kind, line) VALUES (?1, ?2, ?3, ?4)")?;
        for symbol in &symbols {
            statement.execute(params![
                relative,
                symbol.name,
                symbol.kind,
                symbol.line as i64
            ])?;
        }
    }
    let mut symbol_index = 0;
    let mut active_symbol = String::new();
    let mut start = 0;
    loop {
        let end = (start + CHUNK_SPAN).min(lines.len());
        while symbol_index < symbols.len() && symbols[symbol_index].line <= start + 1 {
            active_symbol = symbols[symbol_index].name.clone();
            symbol_index += 1;
        }
        let chunk = lines[start..end].join("\n");
        connection.execute(
            "INSERT INTO chunks(path, start_line, end_line, symbol, content)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                relative,
                (start + 1) as i64,
                end.max(1) as i64,
                active_symbol,
                chunk
            ],
        )?;
        // The chunk's rowid keys its FTS row.
        let rowid = connection.last_insert_rowid();
        connection.execute(
            "INSERT INTO chunks_fts(rowid, path, symbol, content) VALUES (?1, ?2, ?3, ?4)",
            params![rowid, relative, active_symbol, chunk],
        )?;
        if end >= lines.len() {
            break;
        }
        start += CHUNK_STEP;
    }
    Ok(())
}

/// The lines around the first term hit, as absolute 1-based line numbers.
fn excerpt(
    content: &str,
    chunk_start: usize,
    terms: &[String],
    rows: &Limits,
) -> (usize, usize, String) {
    let lines: Vec<&str> = content.lines().collect();
    let lowered: Vec<String> = lines.iter().map(|line| line.to_lowercase()).collect();
    let match_at = lowered
        .iter()
        .position(|line| terms.iter().any(|term| line.contains(term)))
        .unwrap_or(0);
    let first = match_at.saturating_sub(rows.before);
    let last = (match_at + rows.after + 1).min(lines.len());
    let body = if rows.bodies {
        lines[first..last].join("\n")
    } else {
        String::new()
    };
    (
        chunk_start + first,
        chunk_start + last.saturating_sub(1).max(first),
        body,
    )
}

/// One tier's output bounds. Row counts are ceilings, not targets: a call asks
/// for `limit` and gets `min(limit, tier cap)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Limits {
    context: usize,
    symbols: usize,
    map: usize,
    before: usize,
    after: usize,
    bodies: bool,
}

impl Limits {
    fn for_pressure(pressure: ContextPressure) -> Self {
        match pressure {
            ContextPressure::Normal => Self {
                context: 8,
                symbols: 30,
                map: 80,
                before: 3,
                after: 5,
                bodies: true,
            },
            ContextPressure::Amber => Self {
                context: 4,
                symbols: 15,
                map: 40,
                before: 1,
                after: 2,
                bodies: true,
            },
            // Red: the window is nearly full, so rows are locations, not text.
            ContextPressure::Red => Self {
                context: 4,
                symbols: 15,
                map: 20,
                before: 0,
                after: 0,
                bodies: false,
            },
        }
    }
}

/// Model input ceilings, independent of pressure.
const CONTEXT_LIMIT_MAX: usize = 20;
const SYMBOLS_LIMIT_MAX: usize = 100;
const MAP_LIMIT_MAX: usize = 200;

/// `repo_context` arguments.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepoContextArgs {
    query: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    /// Terse rows (path, symbol, line) at any pressure tier.
    #[serde(default)]
    compact: bool,
}

/// `repo_symbols` arguments.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepoSymbolsArgs {
    query: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// `repo_map` arguments.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepoMapArgs {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// Per-workspace open indexes. A `Connection` is not `Sync`, and each call
/// runs inside `spawn_blocking`, so one handle per workspace behind its own
/// lock is the whole concurrency story.
type IndexHandles = Arc<Mutex<HashMap<PathBuf, Arc<Mutex<RepoIndex>>>>>;

static HANDLES: LazyLock<IndexHandles> = LazyLock::new(|| Arc::new(Mutex::new(HashMap::new())));

fn handle_for(workspace: &Path) -> Result<Arc<Mutex<RepoIndex>>> {
    let mut handles = HANDLES
        .lock()
        .map_err(|_| Error::Tool("repo-index handle table is poisoned".to_string()))?;
    if let Some(handle) = handles.get(workspace) {
        return Ok(Arc::clone(handle));
    }
    let handle = Arc::new(Mutex::new(RepoIndex::open(workspace)?));
    handles.insert(workspace.to_path_buf(), Arc::clone(&handle));
    Ok(handle)
}

fn sqlite_error(error: rusqlite::Error) -> Error {
    Error::Tool(format!("repo-index sqlite error: {error}"))
}

/// The one-line answer a non-git workspace gets. Model-visible on purpose: a
/// tool that cannot work here should say so in its result, not fail the call.
fn not_a_repository() -> ToolResult {
    ToolResult {
        tool_name: String::new(),
        output: "Not a git repository — the repo-index family indexes a git workspace only. \
                 Use grep/glob instead."
            .to_string(),
        error: None,
        data: Some(serde_json::json!({"indexed": false, "reason": "not_a_git_repository"})),
    }
}

fn is_git_workspace(workspace: &Path) -> bool {
    workspace.join(".git").exists()
}

fn pressure_of(ctx: &ToolContext) -> ContextPressure {
    ctx.context_pressure
}

fn finish(name: &str, payload: serde_json::Value) -> ToolResult {
    ToolResult {
        tool_name: name.to_string(),
        output: serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string()),
        error: None,
        data: Some(payload),
    }
}

/// Run `body` on the blocking pool: a first index build walks and parses the
/// workspace, which must never sit on a runtime worker.
async fn blocking_index<F>(workspace: PathBuf, body: F) -> Result<serde_json::Value>
where
    F: FnOnce(&mut RepoIndex) -> Result<serde_json::Value> + Send + 'static,
{
    let handle = tokio::task::spawn_blocking(move || {
        let handle = handle_for(&workspace)?;
        let mut index = handle
            .lock()
            .map_err(|_| Error::Tool("repo-index handle is poisoned".to_string()))?;
        body(&mut index)
    })
    .await
    .map_err(|error| Error::Tool(format!("repo-index task failed: {error}")))??;
    Ok(handle)
}

/// The family: three read-only tools, registered by the runtime facade and
/// gated by `[agent.loop] repo_index`. Returns an empty family when the flag
/// is off — the operator's kill switch, checked here so the guarantee holds
/// for every registration path.
pub fn repo_index_tools(config: &std::sync::Arc<config::Config>) -> Vec<Arc<dyn Tool>> {
    if !config.agent.loop_config.repo_index {
        return Vec::new();
    }
    vec![
        Arc::new(RepoContextTool) as Arc<dyn Tool>,
        Arc::new(RepoSymbolsTool) as Arc<dyn Tool>,
        Arc::new(RepoMapTool) as Arc<dyn Tool>,
    ]
}

/// `repo_context` — locate implementation code through the index.
#[derive(Debug, Default)]
pub(crate) struct RepoContextTool;

#[async_trait]
impl Tool for RepoContextTool {
    fn name(&self) -> &str {
        "repo_context"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/repo-context-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Concept, behavior, identifier, or implementation to locate"},
                    "path": {"type": "string", "description": "Optional repository-relative file or directory scope"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 20, "default": 8},
                    "compact": {"type": "boolean", "default": false, "description": "Return location rows without content bodies"}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Locate implementation code via the repo index.")
    }

    fn is_mutation(&self) -> bool {
        // Read-only: it indexes a workspace, but never edits one.
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let args: RepoContextArgs = serde_json::from_value(params)?;
        if !is_git_workspace(&ctx.workspace) {
            let mut result = not_a_repository();
            result.tool_name = self.name().to_string();
            return Ok(result);
        }
        let pressure = pressure_of(&ctx);
        let rows = Limits::for_pressure(pressure);
        let limit = args
            .limit
            .unwrap_or(rows.context)
            .clamp(1, CONTEXT_LIMIT_MAX)
            .min(rows.context);
        let mut payload = blocking_index(ctx.workspace.clone(), move |index| {
            index.context(
                &args.query,
                args.path.as_deref(),
                limit,
                &rows,
                args.compact,
            )
        })
        .await?;
        stamp_pressure(&mut payload, pressure);
        Ok(finish(self.name(), payload))
    }
}

/// `repo_symbols` — find indexed definitions by name.
#[derive(Debug, Default)]
pub(crate) struct RepoSymbolsTool;

#[async_trait]
impl Tool for RepoSymbolsTool {
    fn name(&self) -> &str {
        "repo_symbols"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/repo-symbols-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Exact or partial symbol name"},
                    "path": {"type": "string", "description": "Optional repository-relative file or directory scope"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 100, "default": 30}
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        )
        .with_short_description("Find indexed symbol definitions by exact or partial name.")
    }

    fn is_mutation(&self) -> bool {
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let args: RepoSymbolsArgs = serde_json::from_value(params)?;
        if !is_git_workspace(&ctx.workspace) {
            let mut result = not_a_repository();
            result.tool_name = self.name().to_string();
            return Ok(result);
        }
        let pressure = pressure_of(&ctx);
        let rows = Limits::for_pressure(pressure);
        let limit = args
            .limit
            .unwrap_or(rows.symbols)
            .clamp(1, SYMBOLS_LIMIT_MAX)
            .min(rows.symbols);
        let mut payload = blocking_index(ctx.workspace.clone(), move |index| {
            index.symbols(&args.query, args.path.as_deref(), limit)
        })
        .await?;
        stamp_pressure(&mut payload, pressure);
        Ok(finish(self.name(), payload))
    }
}

/// `repo_map` — the file-level overview of the indexed corpus.
#[derive(Debug, Default)]
pub(crate) struct RepoMapTool;

#[async_trait]
impl Tool for RepoMapTool {
    fn name(&self) -> &str {
        "repo_map"
    }

    fn concurrency(&self) -> crate::ToolConcurrency {
        crate::ToolConcurrency::Parallel
    }

    fn schema(&self) -> ToolSchema {
        ToolSchema::new(
            self.name(),
            include_str!("../../../../prompts/repo-map-tool.md"),
            serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "Optional repository-relative file or directory scope"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": 80}
                },
                "additionalProperties": false
            }),
        )
        .with_short_description("List indexed files with languages and top symbols.")
    }

    fn is_mutation(&self) -> bool {
        false
    }

    async fn execute(&self, ctx: ToolContext, params: serde_json::Value) -> Result<ToolResult> {
        let args: RepoMapArgs = serde_json::from_value(params)?;
        if !is_git_workspace(&ctx.workspace) {
            let mut result = not_a_repository();
            result.tool_name = self.name().to_string();
            return Ok(result);
        }
        let pressure = pressure_of(&ctx);
        let rows = Limits::for_pressure(pressure);
        let limit = args
            .limit
            .unwrap_or(rows.map)
            .clamp(1, MAP_LIMIT_MAX)
            .min(rows.map);
        let mut payload = blocking_index(ctx.workspace.clone(), move |index| {
            index.map(args.path.as_deref(), limit)
        })
        .await?;
        stamp_pressure(&mut payload, pressure);
        Ok(finish(self.name(), payload))
    }
}

/// Every response names the tier it was served under.
fn stamp_pressure(payload: &mut serde_json::Value, pressure: ContextPressure) {
    if let Some(object) = payload.as_object_mut() {
        object.insert("pressure".to_string(), serde_json::json!(pressure.as_str()));
    }
}

#[cfg(test)]
mod tests;
