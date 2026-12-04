//! Ripgrep fast path behind the `grep` tool's search — the upstream
//! embedded-search contract: same wire shape, faster engine, transparent
//! fallback. `workspace::search_workspace_entries` stays the source of truth
//! for scan semantics (gitignore handling, hidden skips, artifact pruning,
//! per-file caps, total-match counting); this module only swaps the scan for
//! a spawned `rg --json` when a binary resolves. A missing or failing rg is
//! invisible on the wire — the caller falls back to the walker.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};

use shared::workspace::{is_build_artifact_dir, BUILD_ARTIFACT_DIRS};

use super::relative_path_from_workspace;
use super::workspace::{trimmed_search_line, WorkspaceSearchMatch, MAX_FILE_BYTES};

/// Where a usable ripgrep may live. The bare name resolves against the
/// gateway process's PATH; the absolute candidates cover the Homebrew
/// prefixes a GUI-launched process does not inherit.
const RG_CANDIDATES: &[&str] = &[
    "rg",
    "/opt/homebrew/bin/rg",
    "/usr/local/bin/rg",
    "/usr/bin/rg",
];

/// Everything one scan needs beyond the roots — built once at the call site,
/// passed by reference through candidate tries, arg building, and parsing.
pub(super) struct ScanParams<'a> {
    pub(super) expression: &'a str,
    pub(super) case_sensitive: bool,
    pub(super) extensions: &'a [String],
    pub(super) max_results: usize,
    pub(super) context: usize,
}

/// Run the search on ripgrep, or `None` when no candidate resolves or any
/// run fails (exit ≥ 2, unreadable stream). Exit 1 is a valid "no matches".
pub(super) fn search(
    root: &Path,
    workspace: &Path,
    params: ScanParams<'_>,
) -> Option<(Vec<WorkspaceSearchMatch>, usize)> {
    for program in RG_CANDIDATES {
        if let Some(found) = run(program, root, workspace, &params) {
            return Some(found);
        }
    }
    None
}

fn run(
    program: &str,
    root: &Path,
    workspace: &Path,
    params: &ScanParams<'_>,
) -> Option<(Vec<WorkspaceSearchMatch>, usize)> {
    let mut command = Command::new(program);
    command
        .args(build_args(root, params))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let mut state = ScanState::new(workspace, root, params.max_results, params.context);
    // Streamed, never buffered whole: a corpus with a million matches emits
    // a million events, and only the capped result rows may take memory.
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else {
            break;
        };
        state.ingest(&line);
    }
    state.flush();
    let status = child.wait().ok()?;
    match status.code() {
        Some(0 | 1) => Some((state.matches, state.match_count)),
        _ => None,
    }
}

fn build_args(root: &Path, params: &ScanParams<'_>) -> Vec<String> {
    let mut args = vec![
        "--json".to_string(),
        "--no-messages".to_string(),
        // Bare byte count: rg reads a suffix-less value as bytes, matching
        // the walker's per-file cap exactly.
        format!("--max-filesize={MAX_FILE_BYTES}"),
    ];
    if !params.case_sensitive {
        args.push("-i".to_string());
    }
    if params.context > 0 {
        args.push("-C".to_string());
        args.push(params.context.to_string());
    }
    for extension in params.extensions {
        args.push("-g".to_string());
        args.push(format!("*.{extension}"));
    }
    // The walker prunes artifact directories by name during descent but
    // honors a walk root inside one; the globs reproduce the descent prune,
    // and the exemption drops them entirely when the root itself sits in an
    // artifact directory.
    if !root_starts_inside_artifact_dir(root) {
        for dir in BUILD_ARTIFACT_DIRS {
            args.push("-g".to_string());
            args.push(format!("!**/{dir}/**"));
        }
    }
    // `--` so a leading-dash expression stays a pattern, and the root stays
    // the single path argument.
    args.push("--".to_string());
    args.push(params.expression.to_string());
    args.push(root.display().to_string());
    args
}

fn root_starts_inside_artifact_dir(root: &Path) -> bool {
    root.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(is_build_artifact_dir)
    })
}

/// Per-file event accumulation, flushed into capped result rows.
struct ScanState<'a> {
    workspace: &'a Path,
    root: &'a Path,
    max_results: usize,
    context: usize,
    matches: Vec<WorkspaceSearchMatch>,
    match_count: usize,
    current: Option<String>,
    lines: HashMap<usize, String>,
    match_set: HashSet<usize>,
    match_order: Vec<usize>,
}

impl<'a> ScanState<'a> {
    fn new(workspace: &'a Path, root: &'a Path, max_results: usize, context: usize) -> Self {
        Self {
            workspace,
            root,
            max_results,
            context,
            matches: Vec::new(),
            match_count: 0,
            current: None,
            lines: HashMap::new(),
            match_set: HashSet::new(),
            match_order: Vec::new(),
        }
    }

    fn ingest(&mut self, line: &str) {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        match event["type"].as_str() {
            Some("match") | Some("context") => {
                let Some(path) = event["data"]["path"]["text"].as_str() else {
                    return;
                };
                if self.current.as_deref() != Some(path) {
                    self.flush();
                    self.current = Some(path.to_string());
                }
                let Some(line_number) = event["data"]["line_number"].as_u64() else {
                    return;
                };
                let line_number = line_number as usize;
                let raw = event["data"]["lines"]["text"].as_str().unwrap_or_default();
                // rg keeps the line terminator in `lines.text`; the walker's
                // `str::lines` never had one.
                let stripped = raw.strip_suffix('\n').unwrap_or(raw);
                let text = stripped.strip_suffix('\r').unwrap_or(stripped);
                self.lines.insert(line_number, text.to_string());
                if event["type"].as_str() == Some("match") {
                    self.match_count += 1;
                    if self.match_set.insert(line_number) {
                        self.match_order.push(line_number);
                    }
                }
            }
            Some("end") => self.flush(),
            // begin / summary / anything new: carries no row.
            _ => {}
        }
    }

    fn flush(&mut self) {
        let Some(path) = self.current.take() else {
            return;
        };
        let relative = workspace_relative(self.workspace, self.root, &path);
        for &line_number in &self.match_order {
            if self.matches.len() >= self.max_results {
                break;
            }
            let Some(raw) = self.lines.get(&line_number) else {
                continue;
            };
            let context_before = self.window(line_number.saturating_sub(self.context), line_number);
            let context_after = self.window(line_number + 1, line_number + 1 + self.context);
            self.matches.push(WorkspaceSearchMatch {
                path: relative.clone(),
                line: line_number,
                line_text: trimmed_search_line(raw),
                context_before,
                context_after,
            });
        }
        self.lines.clear();
        self.match_set.clear();
        self.match_order.clear();
    }

    /// Lines in `[start, end)` that rg actually emitted, as the walker's
    /// `(line_number, text, is_match)` context rows. A context line that is
    /// itself a match keeps `is_match` — the wire convention the renderer
    /// (and the model) relies on.
    fn window(&self, start: usize, end: usize) -> Vec<(usize, String, bool)> {
        if self.context == 0 {
            return Vec::new();
        }
        (start..end)
            .filter_map(|number| {
                let text = self.lines.get(&number)?;
                Some((
                    number,
                    trimmed_search_line(text),
                    self.match_set.contains(&number),
                ))
            })
            .collect()
    }
}

fn workspace_relative(workspace: &Path, root: &Path, raw: &str) -> String {
    let raw_path = Path::new(raw);
    let absolute = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        root.join(raw_path)
    };
    relative_path_from_workspace(workspace, &absolute)
        .display()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn events() -> String {
        [
            r#"{"type":"begin","data":{"path":{"text":"src/lib.rs"}}}"#,
            r#"{"type":"context","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"pub struct Run;\n"},"line_number":1}}"#,
            r#"{"type":"match","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"pub fn persist_run() {\n"},"line_number":2}}"#,
            r#"{"type":"match","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"    persist_run();\n"},"line_number":3}}"#,
            r#"{"type":"context","data":{"path":{"text":"src/lib.rs"},"lines":{"text":"}\n"},"line_number":4}}"#,
            r#"{"type":"end","data":{"path":{"text":"src/lib.rs"}}}"#,
            r#"{"type":"begin","data":{"path":{"text":"src/other.rs"}}}"#,
            r#"{"type":"match","data":{"path":{"text":"src/other.rs"},"lines":{"text":"fn persist_run_again() {}\n"},"line_number":7}}"#,
            r#"{"type":"end","data":{"path":{"text":"src/other.rs"}}}"#,
        ]
        .join("\n")
    }

    fn scan(max_results: usize, context: usize) -> (Vec<WorkspaceSearchMatch>, usize) {
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().to_path_buf();
        let mut state = ScanState::new(&workspace, dir.path(), max_results, context);
        for line in events().lines() {
            state.ingest(line);
        }
        state.flush();
        (state.matches, state.match_count)
    }

    #[test]
    fn parses_match_events_into_the_wire_shape() {
        let (matches, count) = scan(10, 1);
        assert_eq!(count, 3);
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[0].path, "src/lib.rs");
        assert_eq!(matches[0].line, 2);
        assert_eq!(matches[0].line_text, "pub fn persist_run() {");
        assert_eq!(
            matches[0].context_before,
            vec![(1, "pub struct Run;".into(), false)]
        );
        // The context line below is itself a match and keeps is_match.
        assert_eq!(
            matches[0].context_after,
            vec![(3, "    persist_run();".into(), true)]
        );
        assert_eq!(matches[2].path, "src/other.rs");
        assert!(matches[2].context_before.is_empty());
    }

    #[test]
    fn storage_stays_capped_while_the_count_does_not() {
        let (matches, count) = scan(1, 0);
        assert_eq!(count, 3);
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn context_zero_emits_no_context_rows() {
        let (matches, _) = scan(10, 0);
        assert!(matches[0].context_before.is_empty());
        assert!(matches[0].context_after.is_empty());
    }

    #[test]
    fn long_lines_trim_to_the_wire_cap() {
        let long = "x".repeat(300);
        let line = format!(
            r#"{{"type":"match","data":{{"path":{{"text":"a.txt"}},"lines":{{"text":"{long}\n"}},"line_number":1}}}}"#
        );
        let dir = tempfile::tempdir().expect("temp dir");
        let workspace = dir.path().to_path_buf();
        let mut state = ScanState::new(&workspace, dir.path(), 10, 0);
        state.ingest(&line);
        state.flush();
        assert_eq!(state.matches[0].line_text.len(), 240);
    }

    #[test]
    fn missing_binary_yields_no_fast_path() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        fs::write(root.join("a.txt"), "needle\n").expect("corpus");
        let found = run(
            "/nonexistent/rg",
            root,
            dir.path(),
            &ScanParams {
                expression: "needle",
                case_sensitive: false,
                extensions: &[],
                max_results: 10,
                context: 0,
            },
        );
        assert!(found.is_none());
    }

    #[test]
    fn artifact_globs_follow_the_root_exemption() {
        let plain = build_args(
            Path::new("/ws"),
            &ScanParams {
                expression: "x",
                case_sensitive: true,
                extensions: &["rs".to_string()],
                max_results: 10,
                context: 0,
            },
        );
        assert!(plain.contains(&"!**/target/**".to_string()));
        let inside = build_args(
            Path::new("/ws/target"),
            &ScanParams {
                expression: "x",
                case_sensitive: true,
                extensions: &[],
                max_results: 10,
                context: 0,
            },
        );
        assert!(!inside.iter().any(|arg| arg.starts_with('!')));
        let casefold = build_args(
            Path::new("/ws"),
            &ScanParams {
                expression: "x",
                case_sensitive: false,
                extensions: &[],
                max_results: 10,
                context: 2,
            },
        );
        assert!(casefold.contains(&"-i".to_string()));
        assert!(casefold.contains(&"-C".to_string()));
    }

    #[test]
    fn fast_path_agrees_with_the_walker_when_rg_exists() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path();
        let nested = root.join("src");
        fs::create_dir_all(&nested).expect("src");
        fs::write(
            nested.join("lib.rs"),
            "fn needle() {}\ncall(needle);\nfn other() {}\n",
        )
        .expect("corpus");
        fs::write(root.join("skipped.txt"), "needle\n").expect("corpus two");
        let workspace = root.to_path_buf();
        let fast = search(
            root,
            &workspace,
            ScanParams {
                expression: "needle",
                case_sensitive: true,
                extensions: &["rs".to_string()],
                max_results: 10,
                context: 1,
            },
        );
        if fast.is_none() {
            // No ripgrep on this machine — the walker is the only backend.
            return;
        }
        let expression = regex::Regex::new("needle").expect("regex");
        let (slow, slow_count) = super::super::workspace::search_workspace_entries(
            root,
            &workspace,
            &expression,
            &["rs".to_string()],
            10,
            1,
        )
        .expect("walker search");
        let (fast_matches, fast_count) = fast.expect("checked above");
        assert_eq!(fast_count, slow_count);
        let key = |matches: &[WorkspaceSearchMatch]| {
            let mut keys: Vec<(String, usize)> = matches
                .iter()
                .map(|found| (found.path.clone(), found.line))
                .collect();
            keys.sort();
            keys
        };
        assert_eq!(key(&fast_matches), key(&slow));
    }
}
