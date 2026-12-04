//! Repository map: a ranked symbol index of
//! the workspace, injected into the workspace brief so a weak model knows
//! *where things live* before it starts reading files.
//!
//! The map is a pragmatic, dependency-free approximation of a
//! reference-ranked symbol map:
//!
//! 1. **Extraction** — per-language line heuristics (Rust, Python, JS/TS/JSX/TSX,
//!    Go, Java, C/C++, Swift, Kotlin, PHP, Ruby, shell, Lua, Scala, Dart, C#)
//!    produce `(name, line)` definition tags, ctags-style.
//! 2. **References** — each extracted name is counted as an *exact word*
//!    across every other file's content in a single tokenization pass
//! 3. **Graph + ranking** — files are nodes; a reference from file A to a
//!    symbol defined in file B adds a weighted edge `A → B` with exact
//!    multipliers (compound identifiers ≥ 8 chars ×10, leading
//!    underscore ×0.1, symbols defined in > 5 files ×0.1, √reference
//!    count), then a power-iteration PageRank (α = 0.85) distributes file
//!    rank onto definitions. The top-ranked definitions render as
//!    `path:line:name` lines under per-file headings, capped so the map can
//!    never balloon the prompt.
//!
//! The map is pure read and bounded (file count, size, symbol count, char
//! budget), so it is safe to rebuild on every context build; the heuristic
//! scan is milliseconds on typical repos.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Total rendered-map cap: ~1k tokens at chars/4.
pub const MAX_REPO_MAP_CHARS: usize = 4_000;
/// Cap on scanned source files (deterministic path order).
const MAX_SCAN_FILES: usize = 150;
/// Per-file size cap — anything larger is not worth mapping.
const MAX_FILE_BYTES: u64 = 512 * 1024;
/// Cumulative cap on the source content READ per map build. The scan is
/// rebuilt on every context build (the hot path), so even with the per-file
/// and per-count caps a pathological repo (150 files near the 512 KiB cap)
/// would read ~75 MB per turn; this bounds the total to a few milliseconds
/// of I/O on any repo.
const MAX_SCAN_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
/// Per-file symbol cap (first definitions by line order win).
const MAX_SYMBOLS_PER_FILE: usize = 40;
/// PageRank damping factor.
const PAGERANK_ALPHA: f64 = 0.85;
/// Power-iteration count — plenty for a ≤ 150-node graph to converge.
const PAGERANK_ITERATIONS: usize = 20;
/// Minimum page rank edge for a (file, symbol) to be included in the map.
const MIN_SYMBOL_SCORE: f64 = 1e-9;

/// A single definition tag: `name` on 1-based `line` in its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Symbol {
    pub name: String,
    pub line: usize,
}

/// One scanned source file.
struct ScannedFile {
    /// Workspace-relative path.
    rel: String,
    symbols: Vec<Symbol>,
    /// Whole content, kept for the reference-counting pass.
    content: String,
}

/// Scan the workspace for source files, extract symbols, rank them with a
/// reference-graph PageRank, and render the top of the map. Returns
/// `None` when nothing worth mapping was found.
/// Task-ranked build (PC-11 part 4): the global reference-ranked order is
/// the FALLBACK slice; definitions whose file or name match the current
/// task text, and definitions in currently-changed (dirty) files, are
/// boosted ahead of it — the compact changed/recent slice the appendix
/// asks to lead with. Rendering and the `path:line:name` actionability are
/// unchanged, as is the volatile post-history placement.
pub(crate) fn build_repo_map_for_task(
    workspace: &Path,
    task_text: &str,
    changed_files: &[String],
) -> Option<String> {
    let mut ranked = cached_ranked(workspace)?;
    // Task-aware boost (multiplicative: PageRank scores are scale-free).
    let tokens = task_tokens(task_text);
    let lowered = |rel: &str, name: &str| format!("{rel} {}", name.to_ascii_lowercase());
    for (rel, symbol, score) in &mut ranked {
        let haystack = lowered(rel, &symbol.name);
        let mut matches = 0usize;
        for token in &tokens {
            if haystack.contains(token.as_str()) {
                matches += 1;
            }
        }
        if matches > 0 {
            *score *= 1.0 + 3.0 * matches as f64;
        }
        if changed_files.iter().any(|changed| {
            let changed = changed.replace('\\', "/");
            rel.ends_with(&changed) || changed.ends_with(rel.as_str())
        }) {
            *score *= 8.0;
        }
    }
    ranked.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    render_map(&ranked)
}

/// Per-workspace scan cache (PC-11 part 4): the expensive half of the map —
/// reading up to 8 MB of sources and power-iterating the reference graph —
/// is keyed on a stat-only fingerprint (path set + mtime nanos + sizes), so
/// consecutive context builds on an unchanged workspace reuse the ranking
/// and only the cheap task-boost + render re-run. The per-turn delta IS the
/// task ranking; the unchanged base is the cache.
static SCAN_CACHE: std::sync::Mutex<Option<HashMap<PathBuf, CachedRanking>>> =
    std::sync::Mutex::new(None);

#[derive(Clone)]
struct CachedRanking {
    fingerprint: u64,
    ranked: Vec<(String, Symbol, f64)>,
}

/// Stat-only fingerprint of the scanned file set: a source file's mtime,
/// size, or the file list itself changing invalidates the cached ranking.
/// Stats are far cheaper than the content reads + tokenization the ranking
/// costs.
fn scan_fingerprint(workspace: &Path) -> Option<u64> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut paths: Vec<PathBuf> = Vec::new();
    collect_source_paths(workspace, 0, &mut paths)?;
    paths.sort();
    paths.truncate(MAX_SCAN_FILES);
    let mut hasher = DefaultHasher::new();
    for path in &paths {
        let Ok(metadata) = fs::metadata(path) else {
            continue;
        };
        path.hash(&mut hasher);
        if let Ok(modified) = metadata.modified() {
            if let Ok(elapsed) = modified.duration_since(std::time::UNIX_EPOCH) {
                elapsed.as_nanos().hash(&mut hasher);
            }
        }
        metadata.len().hash(&mut hasher);
    }
    paths.len().hash(&mut hasher);
    Some(hasher.finish())
}

fn cached_ranked(workspace: &Path) -> Option<Vec<(String, Symbol, f64)>> {
    let fingerprint = scan_fingerprint(workspace)?;
    let mut cache = SCAN_CACHE.lock().ok()?;
    let cache = cache.get_or_insert_with(HashMap::new);
    if let Some(hit) = cache.get(workspace) {
        if hit.fingerprint == fingerprint {
            return Some(hit.ranked.clone());
        }
    }
    let files = scan_files(workspace)?;
    let ranked = rank_definitions(&files);
    if cache.len() >= 8 {
        cache.clear();
    }
    cache.insert(
        workspace.to_path_buf(),
        CachedRanking {
            fingerprint,
            ranked: ranked.clone(),
        },
    );
    Some(ranked)
}

/// Public measurement preview: the same builder the volatile post-history
/// tail injects, exposed for the context-footprint baseline drills (PC-11)
/// so the before/after breakdown reads production code, not a re-derivation.
pub fn repo_map_preview(workspace: &Path, task_text: &str) -> Option<String> {
    build_repo_map_for_task(workspace, task_text, &[])
}

/// Lowercase alphanumeric tokens long enough to be meaningful task signals.
fn task_tokens(task_text: &str) -> Vec<String> {
    task_text
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .filter(|token| token.len() >= 4)
        .map(|token| token.to_ascii_lowercase())
        .collect()
}

/// Collect source files deterministically (sorted paths), skipping hidden
/// entries and generated/artifact directories.
fn scan_files(workspace: &Path) -> Option<Vec<ScannedFile>> {
    let mut paths: Vec<PathBuf> = Vec::new();
    collect_source_paths(workspace, 0, &mut paths)?;
    paths.sort();
    paths.truncate(MAX_SCAN_FILES);

    let mut files = Vec::with_capacity(paths.len());
    let mut total_bytes: u64 = 0;
    for path in paths {
        let Ok(metadata) = fs::metadata(&path) else {
            continue;
        };
        if metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        if total_bytes.saturating_add(metadata.len()) > MAX_SCAN_TOTAL_BYTES {
            continue;
        }
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        total_bytes += metadata.len();
        let rel = relative_display(workspace, &path);
        let symbols = extract_symbols(&rel, &content);
        if symbols.is_empty() {
            continue;
        }
        let symbols: Vec<Symbol> = symbols.into_iter().take(MAX_SYMBOLS_PER_FILE).collect();
        files.push(ScannedFile {
            rel,
            symbols,
            content,
        });
    }
    Some(files)
}

fn collect_source_paths(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Option<()> {
    if depth > 3 || out.len() >= MAX_SCAN_FILES {
        return Some(());
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            || matches!(
                name.as_ref(),
                "target" | "node_modules" | "dist" | "build" | ".venv" | "__pycache__"
            )
        {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            if is_test_only_name(&name) {
                continue;
            }
            collect_source_paths(&path, depth + 1, out)?;
        } else if file_type.is_file() && is_supported_source(&name) && !is_test_only_name(&name) {
            out.push(path);
        }
    }
    Some(())
}

/// Test-only sources are excluded from the map. They are not navigation
/// targets, and because a test references the code it covers they rank INTO
/// the map on the reference graph — displacing real API surface inside the
/// char budget. Matches the conventions that mark a name as test-only:
/// a `tests`/`test`/`__tests__`/`spec(s)` directory or file stem, the
/// `*.test.*` / `*.spec.*` filename shapes, and Python's `test_*` / Go and
/// Rust's `*_test` module prefixes.
fn is_test_only_name(name: &str) -> bool {
    if matches!(name, "tests" | "test" | "__tests__" | "spec" | "specs") {
        return true;
    }
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    if extension.is_empty() {
        return false;
    }
    stem == "tests"
        || stem == "test"
        || name.contains(".test.")
        || name.contains(".spec.")
        || stem.ends_with("_test")
        || (stem.starts_with("test_") && extension == "py")
}

fn is_supported_source(name: &str) -> bool {
    matches!(
        name.rsplit('.').next().unwrap_or(""),
        "rs" | "py"
            | "js"
            | "jsx"
            | "ts"
            | "tsx"
            | "go"
            | "java"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "hpp"
            | "swift"
            | "kt"
            | "kts"
            | "php"
            | "rb"
            | "sh"
            | "bash"
            | "zsh"
            | "lua"
            | "scala"
            | "dart"
            | "cs"
    )
}

fn relative_display(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

/// Net brace movement on a single source line, for tracking a Rust test
/// module's extent. Counts every brace, so an unbalanced one inside a string
/// literal can end a module early — acceptable for a heuristic scanner that is
/// bounded and rebuilt per context build.
fn brace_delta(line: &str) -> isize {
    line.matches('{').count() as isize - line.matches('}').count() as isize
}

/// Extract `(name, line)` definition tags from a source file with
/// per-language line heuristics. Comment/string lines (leading `//`, `#`,
/// `/*`, `*`, `--`, `"""`, `'''`) are skipped, as is an inline Rust
/// `#[cfg(test)]` module body.
fn extract_symbols(rel: &str, content: &str) -> Vec<Symbol> {
    let ext = rel.rsplit('.').next().unwrap_or("");
    let rust = ext == "rs";
    let mut symbols = Vec::new();
    // Rust test modules are tracked by brace depth from their `mod` line, so
    // a nested `impl` or inner `mod` inside the module cannot end them early.
    let mut pending_cfg_test = false;
    let mut test_mod_depth: Option<usize> = None;
    let mut brace_depth: usize = 0;
    for (index, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim();
        let is_comment = line.is_empty()
            || line.starts_with("//")
            || line.starts_with('#')
            || line.starts_with("/*")
            || line.starts_with('*')
            || line.starts_with("--")
            || line.starts_with("'''")
            || line.starts_with("\"\"\"")
            || line.starts_with("<!--");

        // The `#[cfg(test)]` attribute itself matches the `#` comment rule
        // below, so the marker is recognized ahead of it and the module body
        // is dropped whole rather than mined for definitions.
        if rust {
            if line.starts_with("#[cfg(") && line.contains("test") {
                pending_cfg_test = true;
                continue;
            }
            if pending_cfg_test {
                let module_open_depth = brace_depth;
                brace_depth = brace_depth.saturating_add_signed(brace_delta(line));
                if line.starts_with("mod ") && line.ends_with('{') {
                    test_mod_depth = Some(module_open_depth);
                }
                // A declaration (`mod tests;`) keeps its body in another file.
                // Either way the attribute is spent, so never leak it forward.
                pending_cfg_test = false;
                continue;
            }
            if let Some(depth) = test_mod_depth {
                if !is_comment {
                    brace_depth = brace_depth.saturating_add_signed(brace_delta(line));
                    if brace_depth <= depth {
                        test_mod_depth = None;
                    }
                }
                continue;
            }
        }

        if is_comment {
            continue;
        }
        if rust {
            brace_depth = brace_depth.saturating_add_signed(brace_delta(line));
        }
        let name = match ext {
            "rs" => rust_symbol(line),
            "py" => python_symbol(line),
            "js" | "jsx" | "ts" | "tsx" => js_symbol(line),
            "go" => go_symbol(line),
            "java" => java_symbol(line),
            "c" | "h" | "cc" | "cpp" | "hpp" => cpp_symbol(line),
            "swift" => swift_symbol(line),
            "kt" | "kts" => kotlin_symbol(line),
            "php" => php_symbol(line),
            "rb" => ruby_symbol(line),
            "sh" | "bash" | "zsh" => shell_symbol(line),
            "lua" => lua_symbol(line),
            "scala" => scala_symbol(line),
            "dart" => dart_symbol(line),
            "cs" => csharp_symbol(line),
            _ => None,
        };
        if let Some(name) = name {
            symbols.push(Symbol {
                name,
                line: index + 1,
            });
        }
    }
    symbols
}

/// The first meaningful token of a line after stripping Rust visibility and
/// modifier prefixes (`pub`, `pub(crate)`, `async`, `unsafe`, `const`).
fn rust_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let mut first = tokens.next()?;
    loop {
        // Visibility (`pub`, `pub(crate)`, `pub(super)`) and modifier
        // prefixes are consumed before the kind keyword.
        if first.starts_with("pub")
            || matches!(first, "async" | "unsafe" | "const" | "extern" | "static")
        {
            first = tokens.next()?;
            // `extern "C" fn ...` — consume the string literal too.
            if first.starts_with('"') {
                first = tokens.next()?;
            }
        } else {
            break;
        }
    }
    let kind = first;
    if !matches!(
        kind,
        "fn" | "struct" | "enum" | "trait" | "impl" | "mod" | "type"
    ) {
        return None;
    }
    let name = tokens.next()?;
    Some(clean_name(name))
}

fn python_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    let kind = if first == "async" {
        tokens.next()?
    } else {
        first
    };
    if !matches!(kind, "def" | "class") {
        return None;
    }
    Some(clean_name(tokens.next()?))
}

fn js_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let mut first = tokens.next()?;
    if first == "export" {
        first = tokens.next()?;
    }
    // TypeScript modifiers: `abstract class`, `declare function`, …
    if matches!(first, "abstract" | "declare") {
        first = tokens.next()?;
    }
    let name = match first {
        "function" | "class" | "interface" | "enum" | "namespace" => tokens.next().map(clean_name),
        "type" | "const" | "let" => {
            let candidate = clean_name(tokens.next()?);
            let rest =
                line[line.find(&candidate).unwrap_or(line.len()) + candidate.len()..].trim_start();
            // Only `const X = (` / `const X =>` arrow-function style counts;
            // a plain `const X = 42` is not a definition worth mapping.
            if first == "type"
                || (rest.starts_with('=') && (rest.contains('(') || rest.contains("=>")))
            {
                Some(candidate)
            } else {
                None
            }
        }
        _ => None,
    }?;
    Some(name)
}

fn go_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    let name = match first {
        "func" => {
            // Receiver form: `func (r *T) Name(...)` — skip to the method;
            // plain form: `func Name(...)` — the second token IS the name.
            let mut rest = tokens;
            let second = rest.next()?;
            if second.starts_with('(') {
                rest.next()?; // receiver type token
                rest.next().map(clean_name)
            } else {
                Some(clean_name(second))
            }
        }
        "type" => Some(clean_name(tokens.next()?)),
        _ => None,
    }?;
    Some(name)
}

fn java_symbol(line: &str) -> Option<String> {
    for (i, token) in line.split_whitespace().enumerate() {
        if matches!(token, "class" | "interface" | "enum" | "record") {
            let name = line
                .split_whitespace()
                .nth(i + 1)
                .map(clean_name)
                .unwrap_or_default();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn cpp_symbol(line: &str) -> Option<String> {
    for (i, token) in line.split_whitespace().enumerate() {
        if matches!(token, "struct" | "class" | "enum" | "union" | "namespace") {
            let name = line
                .split_whitespace()
                .nth(i + 1)
                .map(clean_name)
                .unwrap_or_default();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn swift_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let mut first = tokens.next()?;
    // Visibility (`public`, `private`, …) and `static`/`class`/`final`
    // modifiers precede the kind keyword; `@`-attributes live on their own
    // line in Swift, so they never reach here.
    loop {
        if matches!(
            first,
            "public"
                | "private"
                | "internal"
                | "fileprivate"
                | "open"
                | "static"
                | "class"
                | "final"
                | "indirect"
                | "override"
                | "required"
                | "convenience"
        ) {
            first = tokens.next()?;
        } else {
            break;
        }
    }
    if !matches!(
        first,
        "func" | "class" | "struct" | "enum" | "protocol" | "extension" | "actor" | "typealias"
    ) {
        return None;
    }
    Some(clean_name(tokens.next()?))
}

fn kotlin_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let mut first = tokens.next()?;
    loop {
        if matches!(
            first,
            "public"
                | "private"
                | "internal"
                | "protected"
                | "abstract"
                | "open"
                | "final"
                | "sealed"
                | "data"
                | "inner"
                | "override"
                | "suspend"
                | "inline"
                | "external"
                | "annotation"
        ) {
            first = tokens.next()?;
        } else {
            break;
        }
    }
    if first == "enum" {
        // `enum class Foo` / `enum interface Foo`
        if tokens.next()? == "class" {
            return Some(clean_name(tokens.next()?));
        }
        return None;
    }
    if !matches!(
        first,
        "fun" | "class" | "interface" | "object" | "typealias"
    ) {
        return None;
    }
    Some(clean_name(tokens.next()?))
}

fn php_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    // PHP declarations may carry visibility/modifier prefixes
    // (`public function x()`, `final class Y`).
    if matches!(
        first,
        "public" | "private" | "protected" | "static" | "abstract" | "final"
    ) {
        let kind = tokens.next()?;
        return match kind {
            "function" | "class" | "interface" | "trait" | "enum" => {
                Some(clean_name(tokens.next()?))
            }
            _ => None,
        };
    }
    match first {
        "function" | "class" | "interface" | "trait" | "enum" => Some(clean_name(tokens.next()?)),
        _ => None,
    }
}

fn ruby_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    if !matches!(first, "def" | "class" | "module") {
        return None;
    }
    let candidate = tokens.next()?;
    if first == "def" {
        // `def self.method` / `def Klass.method` — the method name is the
        // last dotted segment (a bare `self` is not a definition).
        let last = candidate.rsplit('.').next()?;
        return Some(clean_name(last));
    }
    Some(clean_name(candidate))
}

fn shell_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    if first == "function" {
        // `function name() {` — the `function` keyword form.
        return tokens.next().map(clean_name);
    }
    // `name() {` — the bare POSIX form. Only when the line closes with `{`
    // so an unrelated parenthesized expression is not misread as a function.
    let name = first.split('(').next()?;
    if !name.is_empty() && first.contains('(') && line.trim_end().ends_with('{') {
        return Some(clean_name(name));
    }
    None
}

fn lua_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    let mut kind = first;
    if first == "local" {
        kind = tokens.next()?;
    }
    if kind != "function" {
        return None;
    }
    // `function M.render(widget)` — keep the module-qualified tail (the
    // actual function name), and strip the parameter list.
    let candidate = tokens.next()?;
    let last = candidate.rsplit('.').next()?;
    Some(last.split('(').next()?.to_string())
}

fn scala_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let mut first = tokens.next()?;
    if matches!(
        first,
        "private" | "protected" | "final" | "sealed" | "abstract"
    ) {
        first = tokens.next()?;
    }
    if first == "case" {
        // `case class Foo` / `case object Foo`
        let kind = tokens.next()?;
        if matches!(kind, "class" | "object") {
            return Some(clean_name(tokens.next()?));
        }
        return None;
    }
    match first {
        "def" | "class" | "object" | "trait" | "type" => Some(clean_name(tokens.next()?)),
        _ => None,
    }
}

fn dart_symbol(line: &str) -> Option<String> {
    let mut tokens = line.split_whitespace();
    let first = tokens.next()?;
    if first == "abstract" {
        // `abstract class Foo` / `abstract mixin M`
        let kind = tokens.next()?;
        if matches!(kind, "class" | "mixin") {
            return Some(clean_name(tokens.next()?));
        }
        return None;
    }
    match first {
        "class" | "enum" | "mixin" | "typedef" | "extension" => Some(clean_name(tokens.next()?)),
        _ => None,
    }
}

fn csharp_symbol(line: &str) -> Option<String> {
    for (i, token) in line.split_whitespace().enumerate() {
        if matches!(
            token,
            "class" | "interface" | "enum" | "struct" | "record" | "namespace"
        ) {
            let name = line
                .split_whitespace()
                .nth(i + 1)
                .and_then(|candidate| candidate.rsplit('.').next())
                .map(clean_name)
                .unwrap_or_default();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

/// Strip anything after the identifier (generics, params, `;`, `{`, `:`).
fn clean_name(name: &str) -> String {
    name.chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect()
}

/// Rank every definition with a reference-graph PageRank:
/// edges `referencer → definer` weighted `mul × √refs`, where `mul` boosts
/// compound identifiers (snake/kebab/camel ≥ 8 chars) and penalizes
/// leading-underscore names and symbols defined in many files. A definition
/// with no references gets a 0.1 self-edge so it keeps a sliver of rank.
fn rank_definitions(files: &[ScannedFile]) -> Vec<(String, Symbol, f64)> {
    // name -> files defining it
    let mut defines: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, file) in files.iter().enumerate() {
        for symbol in &file.symbols {
            defines.entry(symbol.name.as_str()).or_default().push(index);
        }
    }

    // One tokenization pass per file: exact-word reference counts.
    // name -> (referencer file idx -> count)
    let mut references: HashMap<&str, HashMap<usize, usize>> = HashMap::new();
    for (index, file) in files.iter().enumerate() {
        for token in file
            .content
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        {
            if token.is_empty() {
                continue;
            }
            if defines.contains_key(token) {
                *references
                    .entry(token)
                    .or_default()
                    .entry(index)
                    .or_insert(0) += 1;
            }
        }
    }
    // Fall back to definitions-as-references when nothing is referenced.
    if references.is_empty() {
        for (name, definers) in &defines {
            for definer in definers {
                references.entry(name).or_default().insert(*definer, 1);
            }
        }
    }

    // Build the weighted adjacency (file index → file index → weight).
    let mut adjacency: HashMap<usize, HashMap<usize, f64>> = HashMap::new();
    for (name, referencers) in &references {
        let definers = &defines[name];
        let mut mul = 1.0_f64;
        let is_snake = name.contains('_') && name.chars().any(char::is_alphabetic);
        let is_kebab = name.contains('-') && name.chars().any(char::is_alphabetic);
        let is_camel = name.chars().any(char::is_uppercase) && name.chars().any(char::is_lowercase);
        if (is_snake || is_kebab || is_camel) && name.len() >= 8 {
            mul *= 10.0;
        }
        if name.starts_with('_') {
            mul *= 0.1;
        }
        if definers.len() > 5 {
            mul *= 0.1;
        }
        for (referencer, count) in referencers {
            let weight = mul * (*count as f64).sqrt();
            for definer in definers {
                adjacency
                    .entry(*referencer)
                    .or_default()
                    .entry(*definer)
                    .and_modify(|existing| *existing += weight)
                    .or_insert(weight);
            }
        }
    }
    for (name, definers) in &defines {
        if !references.contains_key(name) {
            for definer in definers {
                adjacency
                    .entry(*definer)
                    .or_default()
                    .entry(*definer)
                    .and_modify(|existing| *existing += 0.1)
                    .or_insert(0.1);
            }
        }
    }

    // Power-iteration PageRank (networkx's default α = 0.85).
    let nodes: Vec<usize> = (0..files.len()).collect();
    let mut rank: HashMap<usize, f64> = nodes
        .iter()
        .map(|n| (*n, 1.0 / nodes.len() as f64))
        .collect();
    for _ in 0..PAGERANK_ITERATIONS {
        let mut next: HashMap<usize, f64> = HashMap::new();
        let dangling_mass: f64 = nodes
            .iter()
            .filter(|n| !adjacency.contains_key(n))
            .map(|n| rank[n])
            .sum();
        for node in &nodes {
            let mut score = (1.0 - PAGERANK_ALPHA) / nodes.len() as f64;
            score += PAGERANK_ALPHA * dangling_mass / nodes.len() as f64;
            for (source, edges) in &adjacency {
                let total: f64 = edges.values().sum();
                if let Some(weight) = edges.get(node) {
                    score += PAGERANK_ALPHA * rank[source] * weight / total;
                }
            }
            next.insert(*node, score);
        }
        rank = next;
    }

    // Distribute each file's rank across its out-edges onto definitions,
    // accumulated per (file, identifier):
    // `ranked_definitions[(dst, ident)] += rank`.
    let mut ranked_definitions: HashMap<(usize, String), f64> = HashMap::new();
    for (src, edges) in &adjacency {
        let src_rank = rank[src];
        let total: f64 = edges.values().sum();
        for (dst, weight) in edges {
            let share = src_rank * weight / total;
            if share < MIN_SYMBOL_SCORE {
                continue;
            }
            for symbol in &files[*dst].symbols {
                *ranked_definitions
                    .entry((*dst, symbol.name.clone()))
                    .or_insert(0.0) += share;
            }
        }
    }
    let mut ranked: Vec<(String, Symbol, f64)> = ranked_definitions
        .into_iter()
        .filter_map(|((dst, name), score)| {
            let symbol = files[dst]
                .symbols
                .iter()
                .find(|symbol| symbol.name == name)?
                .clone();
            Some((files[dst].rel.clone(), symbol, score))
        })
        .collect();
    ranked.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    ranked
}

/// Render the ranked definitions as per-file `path:line:name` lines within
/// [`MAX_REPO_MAP_CHARS`], grouped by file.
fn render_map(ranked: &[(String, Symbol, f64)]) -> Option<String> {
    if ranked.is_empty() {
        return None;
    }
    let mut files: Vec<(String, Vec<(usize, &str)>)> = Vec::new();
    for (rel, symbol, _) in ranked {
        match files.last_mut() {
            Some((current, symbols)) if *current == *rel => {
                if symbols
                    .iter()
                    .any(|(line, name)| *line == symbol.line && *name == symbol.name)
                {
                    continue;
                }
                symbols.push((symbol.line, symbol.name.as_str()));
            }
            _ => files.push((rel.clone(), vec![(symbol.line, symbol.name.as_str())])),
        }
    }

    let mut lines: Vec<String> = Vec::new();
    let mut total_symbols = 0_usize;
    for (rel, symbols) in &files {
        lines.push(rel.clone());
        for (line, name) in symbols {
            lines.push(format!("  {line}: {name}"));
            total_symbols += 1;
        }
    }
    if total_symbols == 0 {
        return None;
    }

    let header = format!(
        "Repository Map ({} file(s), {total_symbols} symbols; path:line:name):",
        files.len()
    );
    let mut rendered = String::new();
    rendered.push_str(&header);
    for line in &lines {
        if rendered.len() + line.len() + 1 > MAX_REPO_MAP_CHARS {
            break;
        }
        rendered.push('\n');
        rendered.push_str(line);
    }
    Some(rendered)
}

#[cfg(test)]
mod tests;
