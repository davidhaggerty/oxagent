//! Hermetic render check for HTML artifacts — the shared core behind both the
//! benchmark nudge and the `render_check` agent tool.
//!
//! A small model writing a 4 KB canvas program fails in a way no file read can
//! see: the file exists, reads fine, and renders nothing because the script
//! dies on load. Two stages catch that:
//!
//! 1. **Syntax gate** — every `<script>` body is parsed by `node --check`
//!    (~50 ms). This is the cheap half: the observed failures were `h :=`
//!    (Python's walrus in JavaScript), object-literal colons inside a call,
//!    and an unbalanced `scene.add(` — all parse errors.
//! 2. **Headless render** — the page loads in a browser with every hostname
//!    blackholed except the CDNs a task explicitly allows (`allow_hosts`,
//!    drawn from [`CDN_HOST_ALLOWLIST`] — a brief may pin its library to a
//!    public CDN, and a check that cannot resolve it would call a working page
//!    broken), and the verdict combines uncaught console errors with
//!    screenshot pixel variance.
//!
//! The browser is discovered at runtime (`OXAGENT_RENDER_CHECK_BROWSER`
//! override, else the newest shared Playwright `chromium_headless_shell`
//! revision). A machine without one reports `browser_available: false` so a
//! caller can skip rather than blame the model for the environment.

use std::collections::{hash_map::DefaultHasher, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// How long one artifact may take to load and screenshot before the browser
/// is killed. It only bites a page that is wedged or too heavy to paint in 30 s
/// of software GL — a page that renders at all finishes well inside it.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the syntax gate may run before it is abandoned.
const SYNTAX_TIMEOUT: Duration = Duration::from_secs(15);
/// Virtual milliseconds the page runs before the screenshot.
///
/// Chrome advances virtual time only between frames, so an rAF loop converts
/// this budget into `budget / 16ms` rendered frames — and every frame redraws
/// the whole scene on a software rasterizer. Cost therefore scales with frames,
/// not with seconds: 1.5 s (~94 frames) paints the same first frame as an 8 s
/// budget on a page that renders, while capping what a heavy one can spend
/// before the check gives up and reports what it learned.
const VIRTUAL_TIME_BUDGET_MS: u32 = 1500;
/// Screenshot viewport — the review window these artifacts compose for.
pub const VIEWPORT: (u32, u32) = (1280, 720);
/// Grayscale standard deviation below which the screenshot counts as blank.
const BLANK_STDDEV_THRESHOLD: f64 = 2.0;
/// Console error lines kept per check.
const MAX_REPORTED_ERRORS: usize = 8;
/// Console warning lines kept per check. A warning never changes the verdict;
/// it is evidence the model can act on (an unknown three.js constant, a shader
/// that fell back) where "renders" alone says nothing.
const MAX_REPORTED_WARNINGS: usize = 6;
/// Verdicts remembered per process, keyed by artifact bytes.
const CACHE_ENTRIES: usize = 16;
const MAX_ERROR_LINE_CHARS: usize = 300;
/// Where a captured screenshot lands inside the workspace (gitignored state).
pub const SCREENSHOT_DIR: &str = ".oxagent/render";
/// The public CDNs a benchmark brief may point an artifact at. A page whose
/// contract is "pinned three.js from a CDN" cannot be judged by a browser that
/// cannot resolve that CDN; a task may name hosts from this list and nothing
/// else, so the seal stays shut for every other host in the world.
pub const CDN_HOST_ALLOWLIST: &[&str] = &["cdn.jsdelivr.net", "unpkg.com", "esm.sh"];

/// Structural validation for one `allow_hosts` entry: an exact lowercase
/// hostname from [`CDN_HOST_ALLOWLIST`]. A scheme, path, port, wildcard, or
/// userinfo would turn the browser's DNS exemption into something wider than
/// the host it names, so each form is rejected rather than normalized.
pub fn allow_host_error(host: &str) -> Option<&'static str> {
    if host.trim().is_empty() {
        return Some("must not be empty");
    }
    if host.trim() != host {
        return Some("must not carry surrounding whitespace");
    }
    if CDN_HOST_ALLOWLIST.contains(&host) {
        None
    } else {
        Some("is not a CDN a render check may resolve (allowed: cdn.jsdelivr.net, unpkg.com, esm.sh)")
    }
}

/// The chrome `--host-resolver-rules` value for one check: every hostname
/// resolves to NXDOMAIN except the listed ones, which resolve for real. The
/// exemptions come first — the mapping rule matches host by host, and a page
/// that imports its library from an allowed CDN must reach it while every
/// other name stays dead.
pub fn resolver_rules(allow_hosts: &[String]) -> String {
    let mut rules: Vec<String> = allow_hosts
        .iter()
        .map(|host| format!("EXCLUDE {host}"))
        .collect();
    rules.push("MAP * ~NOTFOUND".to_string());
    rules.join(", ")
}

/// One artifact's verdict.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RenderOutcome {
    pub file: String,
    /// False when the page throws uncaught, renders blank, or fails the
    /// syntax gate. A skipped check (`browser_available: false`) is neither.
    pub rendered: bool,
    pub blank: bool,
    /// The syntax gate's verdict: `node --check` failed on a script body.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syntax_error: Option<String>,
    pub console_errors: Vec<String>,
    /// False when no browser could be located — the check was skipped.
    pub browser_available: bool,
    /// The browser ran but produced no screenshot inside its budget: a page too
    /// slow for a software-GL headless browser, or a wedged one. Neither a
    /// blank page nor a working one, so it is not a verdict — a cell skips the
    /// check (and any nudge) rather than telling the model its page is broken.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inconclusive: bool,
    /// Console output that is not a failure: a library warning, a deprecated
    /// constant, a fallback. Never affects `rendered`, but it is the evidence
    /// that tells a model why its page looks wrong while still painting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// True when this verdict came from the byte-identical earlier check, with
    /// no browser run — so a caller can say "unchanged since last time" instead
    /// of implying a fresh probe.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
    /// Workspace-relative screenshot path, when one was captured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot: Option<String>,
}

impl RenderOutcome {
    pub fn skipped(file: impl Into<String>) -> Self {
        Self {
            file: file.into(),
            browser_available: false,
            ..Default::default()
        }
    }

    /// One-line verdict for a model-facing tool result.
    pub fn summary(&self) -> String {
        if let Some(error) = &self.syntax_error {
            return self.with_cache_note(format!("{}: SYNTAX ERROR — {error}", self.file));
        }
        if !self.browser_available {
            return format!(
                "{}: not checked (no render-check browser on this machine)",
                self.file
            );
        }
        if self.inconclusive {
            // The check could not judge, and saying so is the whole point: a
            // model told "not a verdict" retries; a model told "not a verdict,
            // retrying the same file will not change it" moves on to the
            // evidence below or to shrinking the scene.
            let mut summary = format!(
                "{}: UNVERIFIED — no screenshot inside the browser's budget (a page too heavy for software GL, or a wedged one). \
                 This is not a verdict: the page is neither proven working nor proven broken, and re-checking an unchanged file \
                 returns the same non-verdict",
                self.file
            );
            if let Some(first) = self.console_errors.first() {
                summary.push_str(&format!(" — {first}"));
            }
            return self.with_cache_note(summary);
        }
        if self.rendered {
            return self.with_cache_note(format!("{}: renders", self.file));
        }
        let mut summary = format!("{}: does NOT render", self.file);
        if self.blank {
            summary.push_str(" (blank page)");
        }
        if let Some(first) = self.console_errors.first() {
            summary.push_str(&format!(" — {first}"));
        }
        self.with_cache_note(summary)
    }

    /// Marks a verdict served from the byte-identical earlier check. The note
    /// names the cause instead of the mechanism: a model that reads only
    /// "unchanged since the last check" decides the harness is not looking at
    /// its work and rewrites the whole file, when the true answer is that the
    /// edit it just made changed nothing.
    fn with_cache_note(&self, summary: String) -> String {
        if self.cached {
            format!(
                "{summary} [cached verdict: this file's bytes are identical to the last check, so your \
                 most recent edit did not change it — if you expected a change, that edit did not apply]"
            )
        } else {
            summary
        }
    }
}

/// Locate a chrome-headless-shell binary. `OXAGENT_RENDER_CHECK_BROWSER` wins;
/// otherwise the newest revision in the shared Playwright browser cache is
/// used. Never a hardcoded build number.
pub fn find_browser() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("OXAGENT_RENDER_CHECK_BROWSER") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
        // A stale override must not shadow the Playwright cache silently.
        eprintln!(
            "render_check: OXAGENT_RENDER_CHECK_BROWSER points at a missing binary ({}); \
             falling back to the Playwright cache",
            path.display()
        );
    }
    let cache = playwright_cache_dir()?;
    let mut revisions: Vec<(u32, PathBuf)> = Vec::new();
    for entry in fs::read_dir(&cache).ok()?.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(version) = name
            .strip_prefix("chromium_headless_shell-")
            .and_then(|rest| rest.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(platform_dirs) = fs::read_dir(entry.path()) else {
            continue;
        };
        for platform in platform_dirs.flatten() {
            let binary = browser_binary_names()
                .iter()
                .map(|name| platform.path().join(name))
                .find(|path| path.is_file());
            if let Some(binary) = binary {
                revisions.push((version, binary));
            }
        }
    }
    revisions
        .into_iter()
        .max_by_key(|(version, _)| *version)
        .map(|(_, binary)| binary)
}

/// The shared Playwright browser cache root: `HOME` on POSIX, `LOCALAPPDATA`
/// on Windows (where CI leaves `HOME` unset and the cache lives per-user).
fn playwright_cache_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        let local = match std::env::var_os("LOCALAPPDATA") {
            Some(local) => PathBuf::from(local),
            None => PathBuf::from(std::env::var_os("USERPROFILE")?).join("AppData/Local"),
        };
        return Some(local.join("ms-playwright"));
    }
    let home = std::env::var_os("HOME")?;
    let relative = if cfg!(target_os = "macos") {
        "Library/Caches/ms-playwright"
    } else {
        ".cache/ms-playwright"
    };
    Some(PathBuf::from(home).join(relative))
}

/// The headless-shell binary names Playwright ships, newest naming first.
/// Windows binaries carry `.exe`; the older `headless_shell` name is still
/// spelled out for revisions that predate the rename.
fn browser_binary_names() -> &'static [&'static str] {
    if cfg!(windows) {
        &["chrome-headless-shell.exe", "headless_shell.exe"]
    } else {
        &["chrome-headless-shell", "headless_shell"]
    }
}

/// A `file://` URL for a page, with forward slashes and the third slash a
/// Windows drive path needs (`file:///C:/…`).
fn file_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    match text.strip_prefix("//") {
        // A UNC share already names its host: `file://host/share`.
        Some(share) => format!("file://{share}"),
        None if text.starts_with('/') => format!("file://{text}"),
        // A Windows drive path needs the third slash: `file:///C:/…`.
        None => format!("file:///{text}"),
    }
}

/// Build the browser invocation. A Windows `.cmd`/`.bat` wrapper — an npm shim
/// or a scripted test browser — is not a PE image, so `CreateProcess` refuses
/// it with os error 193; hand it to the command interpreter instead.
fn browser_command(browser: &Path, args: &[String]) -> Command {
    if cfg!(windows) && is_batch_wrapper(browser) {
        let mut command = Command::new("cmd");
        command.arg("/C").arg(browser).args(args);
        return command;
    }
    let mut command = Command::new(browser);
    command.args(args);
    command
}

fn is_batch_wrapper(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
        })
}

/// One artifact's identity for the verdict cache: the resolved path, the bytes
/// it held, and the host allowance the check ran under — a page that may fetch
/// its library from an allowed CDN can render where the sealed check cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VerdictKey {
    path: PathBuf,
    content: u64,
    allow_hosts: String,
}

#[derive(Clone)]
struct CachedVerdict {
    key: VerdictKey,
    outcome: RenderOutcome,
    png: Option<Vec<u8>>,
}

/// Verdicts outlive the call that produced them because the caller that needs
/// them repeats itself: an agent re-checks the same file when the last answer
/// was "no verdict", and a byte-identical artifact cannot answer differently.
static VERDICTS: OnceLock<Mutex<VecDeque<CachedVerdict>>> = OnceLock::new();

fn verdict_cache() -> &'static Mutex<VecDeque<CachedVerdict>> {
    VERDICTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Drop every remembered verdict — for tests, and for a caller that wants the
/// next check to run the browser again (a reinstalled browser, a machine that
/// was starved during an earlier check).
pub fn clear_verdict_cache() {
    if let Ok(mut entries) = verdict_cache().lock() {
        entries.clear();
    }
}

fn cache_get(key: &VerdictKey) -> Option<CachedVerdict> {
    let mut entries = verdict_cache().lock().ok()?;
    let index = entries.iter().position(|entry| entry.key == *key)?;
    // Touching an entry makes it newest: the front of the deque is evicted.
    let entry = entries.remove(index)?;
    let replay = entry.clone();
    entries.push_back(entry);
    Some(replay)
}

fn cache_put(key: VerdictKey, outcome: RenderOutcome, png: Option<Vec<u8>>) {
    let Ok(mut entries) = verdict_cache().lock() else {
        return;
    };
    entries.retain(|entry| entry.key != key);
    entries.push_back(CachedVerdict { key, outcome, png });
    while entries.len() > CACHE_ENTRIES {
        entries.pop_front();
    }
}

fn content_hash(html: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    html.hash(&mut hasher);
    hasher.finish()
}

/// Write the rendered frame into the workspace so a vision model can be handed
/// it on a later turn (and the operator can look at it).
fn write_screenshot(workspace: &Path, relative_path: &str, png: &[u8]) -> Option<String> {
    let stem = Path::new(relative_path)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_string());
    let target_dir = workspace.join(SCREENSHOT_DIR);
    fs::create_dir_all(&target_dir).ok()?;
    fs::write(target_dir.join(format!("{stem}.png")), png).ok()?;
    Some(format!("{SCREENSHOT_DIR}/{stem}.png"))
}

/// Serve a remembered verdict, re-capturing its screenshot into this workspace
/// and marking it so the caller does not read it as a fresh probe.
fn replay_verdict(
    workspace: &Path,
    relative_path: &str,
    capture_screenshot: bool,
    cached: CachedVerdict,
) -> RenderOutcome {
    let CachedVerdict {
        mut outcome, png, ..
    } = cached;
    outcome.file = relative_path.to_string();
    outcome.cached = true;
    if capture_screenshot {
        if let Some(png) = &png {
            outcome.screenshot = write_screenshot(workspace, relative_path, png);
        }
    }
    outcome
}

/// Turn one finished browser run into a verdict. A run that produced no
/// screenshot is not a verdict: it keeps every console line the browser did
/// emit (that is where the error that wedged the page lives) and is cached like
/// any other answer, so re-checking unchanged bytes costs nothing.
fn verdict_from_run(
    workspace: &Path,
    relative_path: &str,
    capture_screenshot: bool,
    run: BrowserRun,
    key: &VerdictKey,
) -> RenderOutcome {
    let (console_errors, warnings) = collect_console(&run.stderr);
    let Some(png) = run.screenshot else {
        let mut errors = Vec::new();
        if let Some(failure) = run.failure {
            errors.push(failure);
        }
        errors.extend(console_errors);
        errors.truncate(MAX_REPORTED_ERRORS + 1);
        let outcome = RenderOutcome {
            file: relative_path.to_string(),
            console_errors: errors,
            warnings,
            browser_available: true,
            inconclusive: true,
            ..Default::default()
        };
        cache_put(key.clone(), outcome.clone(), None);
        return outcome;
    };
    let blank = is_blank(&png);
    let uncaught = console_errors
        .iter()
        .any(|line| line.contains("Uncaught") || line.contains("Failed to load module"));
    let mut outcome = RenderOutcome {
        file: relative_path.to_string(),
        rendered: !blank && !uncaught,
        blank,
        syntax_error: None,
        console_errors,
        browser_available: true,
        warnings,
        ..Default::default()
    };
    if capture_screenshot {
        outcome.screenshot = write_screenshot(workspace, relative_path, &png);
    }
    // The workspace-relative screenshot path is not part of a verdict that
    // other workspaces can replay; the frame bytes ride beside it instead.
    let mut stored = outcome.clone();
    stored.screenshot = None;
    cache_put(key.clone(), stored, Some(png));
    outcome
}

/// Check one HTML file: syntax gate first, then the headless render.
/// Synchronous and blocking — callers run it off the async runtime.
/// The first dependency this page cannot resolve, phrased for the model that
/// wrote it. Two shapes count, and both kill the module before its first paint:
/// a `./`/`../` specifier with no file behind it, and an `http(s)` import while
/// the cell runs sealed. A sealed run cannot fetch a CDN, so a page that names
/// one produces an artifact nobody can view — the same blank pane as a missing
/// local file, for a different reason. `allow_hosts` is the task's CDN
/// exemption: the only hosts a brief may legitimately pin a library to.
pub fn unservable_import(
    workspace: &Path,
    html: &str,
    page: &str,
    allow_hosts: &[String],
) -> Option<String> {
    let page_dir = Path::new(page)
        .parent()
        .unwrap_or(Path::new(""))
        .to_path_buf();
    let mut inside_importmap = false;
    for line in html.lines() {
        let lower = line.to_ascii_lowercase();
        let opens_importmap = lower.contains("<script") && lower.contains("importmap");
        if opens_importmap {
            inside_importmap = true;
        }
        // Only a line that imports or references a file carries a dependency;
        // prose that happens to quote a path does not.
        let carries_specifiers = inside_importmap
            || lower.contains(" from ")
            || lower.contains("import")
            || lower.contains("src=")
            || lower.contains("href=");
        if carries_specifiers {
            for specifier in quoted_local_specifiers(line) {
                if specifier.to_ascii_lowercase().contains("favicon") {
                    continue;
                }
                let candidate = resolve_local(&page_dir, &specifier);
                if !workspace.join(&candidate).is_file() {
                    return Some(format!(
                        "the page imports {specifier}, which is not in the workspace — \
                         the import fails and the page paints nothing"
                    ));
                }
            }
            // Remote fetches only matter where a *module* is named: a page may
            // reasonably reference a CDN font or image in `src=`/`href=` and
            // still render offline, but a library import is load-bearing.
            let import_context =
                inside_importmap || lower.contains(" from ") || lower.contains("import");
            let remotes = if import_context {
                quoted_remote_specifiers(line)
            } else {
                Vec::new()
            };
            for remote in remotes {
                let Some(host) = host_of(&remote) else {
                    continue;
                };
                if !allow_hosts
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(&host))
                {
                    return Some(format!(
                        "the page imports {remote} from {host}, which this cell cannot fetch — \
                         the run is sealed and {host} is not an allowed host, so the import fails \
                         and the artifact paints nothing for a reviewer either; import the copy \
                         in the workspace instead"
                    ));
                }
            }
        }
        if lower.contains("</script>") {
            inside_importmap = false;
        }
    }
    None
}

/// Where a local specifier lands, relative to the document that names it.
fn resolve_local(page_dir: &Path, specifier: &str) -> PathBuf {
    if specifier.starts_with("../") {
        page_dir.join(specifier)
    } else {
        page_dir.join(specifier.trim_start_matches("./"))
    }
}

/// A workspace-relative path with `.`/`..` resolved lexically, or `None` when it
/// climbs out of the workspace. A capture stores the path it will serve back, so
/// a page under `src/` that imports `../vendor/three.js` contributes
/// `vendor/three.js` and not a path with a `..` in it.
fn normalize_relative(path: &Path) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part.to_string_lossy().replace('\\', "/")),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The local files a document names, resolved to workspace-relative paths:
/// module specifiers, `src=`/`href=` references and import-map targets, scanned
/// line by line the same way [`unservable_import`] reads them. Files that do not
/// exist are left out — that function is the diagnostic for those.
///
/// This is the "must travel with the page" list a capture needs: a viewer that
/// stores the HTML but not the library it imports shows a blank pane.
pub fn local_dependencies(workspace: &Path, body: &str, page: &str) -> Vec<String> {
    let page_dir = Path::new(page)
        .parent()
        .unwrap_or(Path::new(""))
        .to_path_buf();
    let lower_page = page.to_ascii_lowercase();
    let document = lower_page.ends_with(".html") || lower_page.ends_with(".htm");
    let mut inside_importmap = false;
    let mut found: Vec<String> = Vec::new();
    for line in body.lines() {
        let lower = line.to_ascii_lowercase();
        let carries_specifiers = if document {
            if lower.contains("<script") && lower.contains("importmap") {
                inside_importmap = true;
            }
            inside_importmap
                || lower.contains(" from ")
                || lower.contains("import")
                || lower.contains("src=")
                || lower.contains("href=")
        } else {
            // A source file names its siblings on an import, a require, or a
            // `url(...)`; prose in a comment is not a dependency worth budget.
            lower.contains("import")
                || lower.contains(" from ")
                || lower.contains("require")
                || lower.contains("url(")
        };
        if carries_specifiers {
            for specifier in quoted_local_specifiers(line) {
                if specifier.to_ascii_lowercase().contains("favicon") {
                    continue;
                }
                let candidate = resolve_local(&page_dir, &specifier);
                if !workspace.join(&candidate).is_file() {
                    continue;
                }
                if let Some(path) = normalize_relative(&candidate) {
                    found.push(path);
                }
            }
        }
        if document && lower.contains("</script>") {
            inside_importmap = false;
        }
    }
    found.sort();
    found.dedup();
    found
}

/// The `http(s)` specifiers a single line quotes.
fn quoted_remote_specifiers(line: &str) -> Vec<String> {
    quoted_specifiers(line)
        .into_iter()
        .filter(|value| value.starts_with("http://") || value.starts_with("https://"))
        .collect()
}

/// The hostname a URL names, lowercased, with userinfo and port removed.
fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The `./` and `../` specifiers a single line quotes, without query strings or
/// fragments.
fn quoted_local_specifiers(line: &str) -> Vec<String> {
    quoted_specifiers(line)
        .into_iter()
        .filter(|value| value.starts_with("./") || value.starts_with("../"))
        .collect()
}

/// Every specifier a single line quotes, trimmed of query strings and
/// fragments.
fn quoted_specifiers(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    for quote in ['"', '\''] {
        let mut rest = line;
        while let Some(start) = rest.find(quote) {
            let after = &rest[start + 1..];
            let Some(end) = after.find(quote) else { break };
            let value = &after[..end];
            let trimmed = value.split(['?', '#']).next().unwrap_or(value).trim();
            if !trimmed.is_empty() {
                found.push(trimmed.to_string());
            }
            rest = &after[end + 1..];
        }
    }
    found
}

pub fn check_html(
    workspace: &Path,
    relative_path: &str,
    capture_screenshot: bool,
    allow_hosts: &[String],
) -> RenderOutcome {
    let absolute = workspace.join(relative_path);
    let Ok(html) = fs::read_to_string(&absolute) else {
        return RenderOutcome {
            file: relative_path.to_string(),
            console_errors: vec!["artifact file not found in the workspace".to_string()],
            browser_available: true,
            ..Default::default()
        };
    };

    let key = VerdictKey {
        path: absolute.clone(),
        content: content_hash(&html),
        allow_hosts: allow_hosts.join(","),
    };
    if let Some(cached) = cache_get(&key) {
        return replay_verdict(workspace, relative_path, capture_screenshot, cached);
    }

    // Stage 1: the cheap parse gate. A script that cannot parse cannot run,
    // so there is no reason to pay for a browser — or to remember the answer.
    if let Some(syntax_error) = syntax_gate(&html) {
        return RenderOutcome {
            file: relative_path.to_string(),
            syntax_error: Some(syntax_error),
            browser_available: true,
            ..Default::default()
        };
    }

    // Stage 2: the page's own files must be where it says they are, and it may
    // not depend on a host the run cannot reach. A module script whose import
    // fails dies at load and paints nothing, and a screenshot cannot tell that
    // apart from a sparse scene: one line of hint text is enough pixel variance
    // to look "not blank" while the whole diorama is missing. Resolving the
    // specifiers names the failure instead of leaving a reviewer with a blank
    // pane and no reason.
    if let Some(missing) = unservable_import(workspace, &html, relative_path, allow_hosts) {
        return RenderOutcome {
            file: relative_path.to_string(),
            console_errors: vec![missing],
            browser_available: true,
            ..Default::default()
        };
    }

    // Stage 3: the real render.
    let Some(browser) = find_browser() else {
        return RenderOutcome::skipped(relative_path);
    };
    let scratch = std::env::temp_dir().join(format!(
        "oxmark-render-check-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let shot = scratch.join("shot.png");
    let _ = fs::create_dir_all(&scratch);
    let url = file_url(&absolute);
    let result = run_browser(
        &browser,
        &[
            "--headless".into(),
            "--disable-gpu".into(),
            "--no-first-run".into(),
            "--disable-extensions".into(),
            // Local ES-module imports (a vendored library directory) are
            // same-origin file:// reads Chrome blocks by default.
            "--allow-file-access-from-files".into(),
            format!("--user-data-dir={}", scratch.join("profile").display()),
            format!("--screenshot={}", shot.display()),
            format!("--window-size={},{}", VIEWPORT.0, VIEWPORT.1),
            // Hermetic seal: every hostname resolves to NXDOMAIN, so a CDN
            // import fails fast and visibly instead of fetching — except the
            // hosts this task named, which a page may legitimately import its
            // pinned library from.
            format!("--host-resolver-rules={}", resolver_rules(allow_hosts)),
            // Frames, not seconds: the budget is virtual time, and a page with
            // an animation loop pays for every frame it draws. See
            // VIRTUAL_TIME_BUDGET_MS.
            format!("--virtual-time-budget={VIRTUAL_TIME_BUDGET_MS}"),
            "--enable-logging=stderr".into(),
            "--v=0".into(),
            url,
        ],
        &shot,
    );

    let _ = fs::remove_dir_all(&scratch);
    match result {
        Ok(run) => verdict_from_run(workspace, relative_path, capture_screenshot, run, &key),
        // A browser that cannot even start is an environment gap, not a page
        // verdict: reporting "does NOT render" would blame the artifact for it.
        Err(error) => RenderOutcome {
            file: relative_path.to_string(),
            console_errors: vec![error],
            browser_available: true,
            inconclusive: true,
            ..Default::default()
        },
    }
}

/// Extract every `<script>` body and parse it with `node --check`. Returns the
/// first failure, or `None` when every body parses (or `node` is absent — an
/// environment gap must never fail a cell).
pub fn syntax_gate(html: &str) -> Option<String> {
    let bodies = script_bodies(html);
    if bodies.is_empty() {
        return None;
    }
    let scratch = std::env::temp_dir().join(format!(
        "oxmark-syntax-gate-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&scratch).ok()?;
    let mut failure = None;
    for (index, body) in bodies.iter().enumerate() {
        let path = scratch.join(format!("script-{index}.mjs"));
        if fs::write(&path, body).is_err() {
            continue;
        }
        match run_bounded(
            Command::new("node").arg("--check").arg(&path),
            SYNTAX_TIMEOUT,
        ) {
            Ok(Some((success, stderr))) => {
                if !success {
                    failure = Some(first_error_line(&stderr));
                    break;
                }
            }
            // `node` missing or unrunnable: the gate cannot judge.
            Ok(None) | Err(_) => break,
        }
    }
    let _ = fs::remove_dir_all(&scratch);
    failure
}

/// The `<script>…</script>` bodies of a document, in order. A document with no
/// script at all yields none, and the gate stays silent.
fn script_bodies(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut bodies = Vec::new();
    let mut cursor = 0usize;
    while let Some(open) = lower[cursor..].find("<script") {
        let open = cursor + open;
        let Some(tag_end) = lower[open..].find('>') else {
            break;
        };
        let tag = &lower[open..open + tag_end];
        let body_start = open + tag_end + 1;
        let Some(close) = lower[body_start..].find("</script") else {
            // An unterminated script still executes at EOF; judge its body.
            if is_javascript_script(tag) {
                bodies.push(html[body_start..].to_string());
            }
            break;
        };
        if is_javascript_script(tag) {
            bodies.push(html[body_start..body_start + close].to_string());
        }
        cursor = body_start + close;
    }
    bodies
        .into_iter()
        .filter(|body| !body.trim().is_empty())
        .collect()
}

/// Whether a `<script …>` opening tag carries JavaScript. An import map is
/// JSON and a data block is whatever its type says; parsing either as a
/// program reports `Unexpected token ':'` on a perfectly good page — and an
/// import map is exactly how a vendored-library page is written.
fn is_javascript_script(lower_tag: &str) -> bool {
    let Some(kind) = attribute_value(lower_tag, "type") else {
        return true;
    };
    matches!(
        kind.trim().trim_matches(['"', '\'']),
        "" | "module" | "text/javascript" | "application/javascript"
    )
}

/// The value of one attribute in a lowercased opening tag, quoted or bare.
fn attribute_value<'tag>(lower_tag: &'tag str, name: &str) -> Option<&'tag str> {
    let start = lower_tag.find(name)? + name.len();
    let rest = lower_tag[start..].trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let after = &rest[1..];
        let end = after.find(quote)?;
        Some(&after[..end])
    } else {
        let end = rest
            .find(|character: char| character.is_whitespace() || character == '>')
            .unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

/// What one browser invocation produced. A page problem is never an `Err`: a
/// page that wedges, or a browser that dies, still owes the caller every
/// console line it emitted before it did.
struct BrowserRun {
    stderr: String,
    screenshot: Option<Vec<u8>>,
    /// Why no screenshot was written — set only when `screenshot` is `None`.
    failure: Option<String>,
}

/// The per-artifact browser budget. `OXAGENT_RENDER_CHECK_TIMEOUT_MS` exists so
/// a test can drive the no-screenshot path without waiting out a real page;
/// every production caller gets [`CHECK_TIMEOUT`].
fn check_timeout() -> Duration {
    std::env::var("OXAGENT_RENDER_CHECK_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|millis| *millis > 0)
        .map(Duration::from_millis)
        .unwrap_or(CHECK_TIMEOUT)
}

/// Run a browser, bound it by [`check_timeout`], and collect its console output
/// plus the screenshot bytes.
fn run_browser(browser: &Path, args: &[String], screenshot: &Path) -> Result<BrowserRun, String> {
    let timeout = check_timeout();
    let mut child = browser_command(browser, args)
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|error| format!("failed to launch render-check browser: {error}"))?;
    let mut stderr_pipe = child.stderr.take().ok_or("browser stderr unavailable")?;
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut text = String::new();
        let _ = stderr_pipe.read_to_string(&mut text);
        text
    });
    let started = Instant::now();
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() > timeout {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(format!("render-check browser wait failed: {error}")),
        }
    }
    let stderr = reader
        .join()
        .unwrap_or_else(|_| "render-check stderr reader panicked".to_string());
    let screenshot_bytes = fs::read(screenshot).ok().filter(|bytes| !bytes.is_empty());
    let failure = screenshot_bytes.is_none().then(|| {
        if timed_out {
            format!(
                "the browser hit its {:.1}s budget without writing a screenshot (a page too \
                 heavy for software GL, or a wedged one)",
                timeout.as_secs_f32()
            )
        } else {
            "the browser exited without writing a screenshot".to_string()
        }
    });
    Ok(BrowserRun {
        stderr,
        screenshot: screenshot_bytes,
        failure,
    })
}

/// Run a command with a deadline. `Ok(None)` means the binary is absent.
fn run_bounded(
    command: &mut Command,
    timeout: Duration,
) -> std::io::Result<Option<(bool, String)>> {
    let mut child = match command.stdout(Stdio::null()).stderr(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut stderr_pipe = match child.stderr.take() {
        Some(pipe) => pipe,
        None => return Ok(None),
    };
    let reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut text = String::new();
        let _ = stderr_pipe.read_to_string(&mut text);
        text
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    break child.wait()?;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(error),
        }
    };
    let stderr = reader.join().unwrap_or_default();
    Ok(Some((status.success(), stderr)))
}

/// Console lines from chrome's stderr, split into failures and warnings.
///
/// A failure decides the verdict; a warning never does. Warnings are still worth
/// carrying: `THREE.WebGLProgram: Unsupported toneMapping: undefined` is a real
/// bug in the page that a painted frame hides, and a model given only "renders"
/// has no reason to go looking for it.
fn collect_console(stderr: &str) -> (Vec<String>, Vec<String>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for line in stderr.lines() {
        let fails = line.contains("Uncaught")
            || line.contains("Failed to load module")
            || line.contains("ERROR:console")
            || line.contains("ERR_NAME_NOT_RESOLVED")
            || line.contains("ERR_INTERNET_DISCONNECTED");
        if fails {
            if errors.len() < MAX_REPORTED_ERRORS {
                errors.push(trimmed_line(line));
            }
            continue;
        }
        let logged = line.contains("INFO:CONSOLE") || line.contains("CONSOLE:");
        // Driver chatter describes the screenshot machinery, not the page.
        if !logged || line.contains("GL Driver Message") || line.contains("will no longer repeat") {
            continue;
        }
        let trimmed = trimmed_line(line);
        if warnings.len() < MAX_REPORTED_WARNINGS && !warnings.contains(&trimmed) {
            warnings.push(trimmed);
        }
    }
    (errors, warnings)
}

/// One console line, trimmed and bounded — chrome prefixes every line with a
/// timestamp, a severity, and the source location.
fn trimmed_line(line: &str) -> String {
    let trimmed = line.trim();
    let mut owned: String = trimmed.chars().take(MAX_ERROR_LINE_CHARS).collect();
    if owned.len() < trimmed.len() {
        owned.push('…');
    }
    owned
}

/// The first meaningful line of a tool's stderr (node prints the file, the
/// offending source line, and then the message).
fn first_error_line(stderr: &str) -> String {
    // node prints `<file>`, the offending source line, then the message; the
    // SyntaxError sentence is the one a model can act on.
    let chosen = stderr
        .lines()
        .map(str::trim)
        .find(|line| line.contains("SyntaxError"))
        .or_else(|| {
            stderr
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty() && !line.starts_with("at "))
        })
        .unwrap_or("the script failed to parse");
    let mut owned: String = chosen.chars().take(MAX_ERROR_LINE_CHARS).collect();
    if owned.len() < chosen.len() {
        owned.push('…');
    }
    owned
}

/// Blankness = grayscale pixel standard deviation.
fn is_blank(png_bytes: &[u8]) -> bool {
    let Ok(image) = image::load_from_memory(png_bytes) else {
        return true;
    };
    let gray = image.to_luma8();
    let pixels: Vec<f64> = gray.pixels().map(|pixel| f64::from(pixel[0])).collect();
    let count = pixels.len() as f64;
    if count == 0.0 {
        return true;
    }
    let mean = pixels.iter().sum::<f64>() / count;
    let variance = pixels
        .iter()
        .map(|pixel| (pixel - mean) * (pixel - mean))
        .sum::<f64>()
        / count;
    variance.sqrt() < BLANK_STDDEV_THRESHOLD
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Browser-backed tests set process-global overrides; they must not overlap.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A scripted stand-in for chrome-headless-shell: the test names the body,
    /// so it can write a frame, log console lines, or hang. The body is Node,
    /// so one body serves every platform — Windows cannot start a shell script
    /// through `CreateProcess`, and `fake_browser` wraps the same body there.
    #[cfg(not(windows))]
    fn fake_browser(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("fake-browser.sh");
        std::fs::write(&script, format!("#!/usr/bin/env node\n{body}\n")).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[cfg(windows)]
    fn fake_browser(dir: &Path, body: &str) -> PathBuf {
        std::fs::write(dir.join("fake-browser.js"), format!("{body}\n")).unwrap();
        let wrapper = dir.join("fake-browser.cmd");
        std::fs::write(
            &wrapper,
            "@echo off\r\nnode \"%~dp0fake-browser.js\" %*\r\n",
        )
        .unwrap();
        wrapper
    }

    /// A JS string literal for a path, with Windows backslashes escaped.
    fn js_string(value: &str) -> String {
        let mut quoted = String::from("\"");
        for character in value.chars() {
            match character {
                '\\' => quoted.push_str("\\\\"),
                '"' => quoted.push_str("\\\""),
                '\n' => quoted.push_str("\\n"),
                '\r' => quoted.push_str("\\r"),
                _ => quoted.push(character),
            }
        }
        quoted.push('"');
        quoted
    }

    /// The `--screenshot=` plumbing every fake browser body starts with.
    const SHOT_ARG: &str = r#"const fs = require('fs');
let out = '';
for (const arg of process.argv.slice(2)) {
  if (arg.startsWith('--screenshot=')) {
    out = arg.slice('--screenshot='.length);
  }
}"#;

    /// A non-blank frame, so the verdict can be `renders`.
    fn checker_png(path: &Path) {
        let mut frame = image::RgbImage::new(64, 64);
        for (x, y, pixel) in frame.enumerate_pixels_mut() {
            *pixel = if (x / 8 + y / 8) % 2 == 0 {
                image::Rgb([24, 24, 24])
            } else {
                image::Rgb([232, 232, 232])
            };
        }
        frame.save(path).unwrap();
    }

    fn browser_runs(counter: &Path) -> usize {
        std::fs::read_to_string(counter)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    #[test]
    fn a_missing_local_import_fails_the_check_and_names_the_file() {
        let workspace = tempfile::tempdir().unwrap();
        let html = r#"<!DOCTYPE html><html><body>
<script type="importmap">
{ "imports": { "three": "./vendor/three.module.js" } }
</script>
<script type="module">
import * as THREE from 'three';
</script></body></html>"#;
        std::fs::write(workspace.path().join("pagoda.html"), html).unwrap();
        let missing = unservable_import(workspace.path(), html, "pagoda.html", &[])
            .expect("a page whose library is absent must not report a pass");
        assert!(missing.contains("./vendor/three.module.js"), "{missing}");

        // The check itself refuses it — this is the verdict the pagoda cell
        // never got: its page imported a library that was not there and the
        // browser still reported "renders".
        let outcome = check_html(workspace.path(), "pagoda.html", false, &[]);
        assert!(!outcome.rendered, "a 404 import is not a pass");
        assert!(
            outcome
                .console_errors
                .first()
                .is_some_and(|line| line.contains("./vendor/three.module.js")),
            "errors={:?} syntax={:?} blank={} rendered={}",
            outcome.console_errors,
            outcome.syntax_error,
            outcome.blank,
            outcome.rendered
        );

        std::fs::create_dir_all(workspace.path().join("vendor")).unwrap();
        std::fs::write(
            workspace.path().join("vendor/three.module.js"),
            "export const REVISION = '169';",
        )
        .unwrap();
        assert!(
            unservable_import(workspace.path(), html, "pagoda.html", &[]).is_none(),
            "the same page passes once its library is beside it"
        );
    }

    #[test]
    fn prose_that_quotes_a_path_is_not_a_dependency() {
        let workspace = tempfile::tempdir().unwrap();
        let html = "<html><body><!-- palette notes: ./docs/missing.md --><p>hi</p></body></html>";
        std::fs::write(workspace.path().join("page.html"), html).unwrap();
        assert!(unservable_import(workspace.path(), html, "page.html", &[]).is_none());
        assert!(local_dependencies(workspace.path(), html, "page.html").is_empty());
    }

    #[test]
    fn local_dependencies_normalizes_a_parent_hop() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(workspace.path().join("src")).unwrap();
        std::fs::write(workspace.path().join("three.js"), "").unwrap();
        let body = "<script type=\"module\">import '../three.js';</script>";
        assert_eq!(
            local_dependencies(workspace.path(), body, "src/page.html"),
            vec!["three.js".to_string()],
            "a parent hop resolves to the path the capture stores and serves"
        );
        assert_eq!(
            local_dependencies(
                workspace.path(),
                "<p>import '../../escape.js'</p>",
                "src/page.html"
            ),
            Vec::<String>::new(),
            "a path above the workspace is not a dependency the capture can carry"
        );
    }

    #[test]
    fn local_dependencies_lists_the_files_a_page_loads() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("three.js"), "").unwrap();
        std::fs::create_dir_all(workspace.path().join("src")).unwrap();
        std::fs::write(workspace.path().join("src/main.js"), "").unwrap();
        let body = concat!(
            "<script type=\"importmap\">{\"imports\":{\"three\":\"./three.js\"}}</script>\n",
            "<script type=\"module\">import './src/main.js';</script>"
        );
        assert_eq!(
            local_dependencies(workspace.path(), body, "page.html"),
            vec!["src/main.js".to_string(), "three.js".to_string()],
            "an import-map target and a module specifier are both dependencies"
        );
        std::fs::remove_file(workspace.path().join("three.js")).unwrap();
        assert_eq!(
            local_dependencies(workspace.path(), body, "page.html"),
            vec!["src/main.js".to_string()],
            "a missing file is unservable_import's report, not a dependency to carry"
        );
    }

    #[test]
    fn a_sealed_run_refuses_a_cdn_import() {
        // The failure behind unviewable artifacts: a page fetches its library
        // from a CDN, the cell has no network, and the artifact is blank for
        // every reviewer who cannot reach that host either.
        let workspace = tempfile::tempdir().unwrap();
        let html = r#"<html><head><script type="importmap">
{ "imports": { "three": "https://cdn.jsdelivr.net/npm/three@0.169.0/build/three.module.js" } }
</script></head><body></body></html>"#;
        std::fs::write(workspace.path().join("pagoda.html"), html).unwrap();

        let refused = unservable_import(workspace.path(), html, "pagoda.html", &[])
            .expect("a sealed cell cannot fetch a CDN");
        assert!(refused.contains("cdn.jsdelivr.net"), "{refused}");

        // A task that pins a CDN on purpose names that host — and only that one.
        let allowed = vec!["cdn.jsdelivr.net".to_string()];
        assert!(unservable_import(workspace.path(), html, "pagoda.html", &allowed).is_none());
        let other = vec!["unpkg.com".to_string()];
        assert!(unservable_import(workspace.path(), html, "pagoda.html", &other).is_some());
    }

    #[test]
    fn syntax_gate_catches_the_observed_failures() {
        // The three real failures from the pagoda cells.
        for (label, body) in [
            ("walrus", "<script>const x = (h := 1);</script>"),
            (
                "object-literal-in-call",
                "<script>o.set(x: 1, y: 2);</script>",
            ),
            (
                "unbalanced",
                "<script>scene.add(new Mesh(\n  a,\n  b\n).position([1, 2, 3]);</script>",
            ),
        ] {
            let verdict = syntax_gate(body);
            assert!(verdict.is_some(), "{label} must fail the gate: {verdict:?}");
        }
    }

    #[test]
    fn syntax_gate_passes_valid_scripts_and_ignores_markup() {
        assert!(syntax_gate("<script>const x = 1;</script>").is_none());
        assert!(syntax_gate("<html><body>no scripts here</body></html>").is_none());
        assert!(syntax_gate("<script type=\"importmap\">{}</script>").is_none());
        // A real import map is JSON, not a program. Judging it as script
        // reports `Unexpected token ':'` on the documented vendored-library
        // pattern — the page is fine and the gate is wrong.
        assert!(syntax_gate(
            "<script type=\"importmap\">\n{ \"imports\": { \"three\": \"./vendor/three.module.js\" } }\n</script>"
        )
        .is_none());
        assert!(syntax_gate("<script type='application/json'>{ \"a\": 1 }</script>").is_none());
        // A module body is still a program and still judged.
        assert!(syntax_gate("<script type=\"module\">const x = (h := 1);</script>").is_some());
    }

    #[test]
    fn script_bodies_handles_unterminated_and_empty() {
        assert_eq!(script_bodies("<script></script>").len(), 0);
        assert_eq!(
            script_bodies("<script>a</script>b<script>c</script>").len(),
            2
        );
        assert_eq!(script_bodies("<script>dangling").len(), 1);
        // Attribute-heavy opening tags still split on the first '>'.
        assert_eq!(
            script_bodies("<script type=\"module\" defer>code</script>").len(),
            1
        );
    }

    #[test]
    fn resolver_rules_seal_every_host_except_the_allowed_ones() {
        // No allowance: the seal as it always was.
        assert_eq!(resolver_rules(&[]), "MAP * ~NOTFOUND");
        // An allowed CDN is exempted BEFORE the catch-all, so the page may
        // actually fetch the library its brief pins.
        assert_eq!(
            resolver_rules(&["cdn.jsdelivr.net".to_string()]),
            "EXCLUDE cdn.jsdelivr.net, MAP * ~NOTFOUND"
        );
        assert_eq!(
            resolver_rules(&["unpkg.com".to_string(), "esm.sh".to_string()]),
            "EXCLUDE unpkg.com, EXCLUDE esm.sh, MAP * ~NOTFOUND"
        );
    }

    #[test]
    fn allow_hosts_accepts_only_the_cdn_allowlist_verbatim() {
        for host in CDN_HOST_ALLOWLIST {
            assert_eq!(allow_host_error(host), None, "{host} must be allowed");
        }
        // Anything that would widen the exemption beyond the named host is
        // rejected rather than trimmed: scheme, path, port, wildcard, case,
        // whitespace, or a host that is not on the list at all.
        for host in [
            "https://cdn.jsdelivr.net",
            "cdn.jsdelivr.net/npm",
            "cdn.jsdelivr.net:443",
            "*.jsdelivr.net",
            "cdn.jsdelivr.net ",
            "CDN.JSDELIVR.NET",
            "",
            "evil.example",
        ] {
            assert!(allow_host_error(host).is_some(), "{host:?} must be refused");
        }
    }

    #[test]
    fn a_cached_verdict_says_the_file_did_not_change() {
        // The note must name the cause. A model that reads only "unchanged
        // since the last check" decides the harness is not looking at its work
        // and rewrites the whole page; the truth is that its edit changed no
        // bytes, and saying so is what stops the spiral.
        let cached = RenderOutcome {
            file: "pagoda.html".to_string(),
            rendered: true,
            browser_available: true,
            cached: true,
            ..Default::default()
        };
        let summary = cached.summary();
        assert!(summary.contains("bytes are identical"), "{summary}");
        assert!(summary.contains("did not apply"), "{summary}");

        let fresh = RenderOutcome {
            file: "pagoda.html".to_string(),
            rendered: true,
            browser_available: true,
            cached: false,
            ..Default::default()
        };
        assert!(!fresh.summary().contains("cached verdict"));
    }

    #[test]
    fn missing_file_is_a_reported_failure() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = check_html(dir.path(), "nope.html", false, &[]);
        assert!(!outcome.rendered);
        assert!(outcome.console_errors[0].contains("not found"));
    }

    #[test]
    fn outcome_summary_names_the_verdict() {
        let syntax = RenderOutcome {
            file: "pagoda.html".to_string(),
            syntax_error: Some("SyntaxError: Unexpected token ':'".to_string()),
            browser_available: true,
            ..Default::default()
        };
        assert!(syntax.summary().contains("SYNTAX ERROR"));

        let blank = RenderOutcome {
            file: "pagoda.html".to_string(),
            blank: true,
            browser_available: true,
            ..Default::default()
        };
        assert!(blank.summary().contains("blank page"));

        let skipped = RenderOutcome::skipped("pagoda.html");
        assert!(skipped.summary().contains("not checked"));
    }

    #[test]
    fn a_check_that_never_finished_is_unverified_not_a_failure() {
        // Software-GL browsers can starve on a heavy three.js page and write no
        // screenshot; that says nothing about the page, so it must never read
        // as "does NOT render" (which nudges a model to chase a phantom bug).
        let inconclusive = RenderOutcome {
            file: "pagoda.html".to_string(),
            console_errors: vec![
                "the browser produced no screenshot within its 30s budget".to_string()
            ],
            browser_available: true,
            inconclusive: true,
            ..Default::default()
        };
        assert!(!inconclusive.rendered);
        let summary = inconclusive.summary();
        assert!(summary.contains("UNVERIFIED"), "{summary}");
        assert!(!summary.contains("does NOT render"), "{summary}");
    }

    #[test]
    fn console_split_keeps_warnings_apart_from_failures() {
        // The lines the live pagoda cells actually produced: a real three.js
        // warning, driver chatter about the screenshot machinery, and an
        // uncaught error. Only the last one is a verdict input.
        let stderr = r#"
[1204/150120.692712:INFO:CONSOLE:19458] "THREE.WebGLProgram: Unsupported toneMapping: undefined", source: file:///w/vendor/three.module.js (19458)
[1204/150120.694641:INFO:CONSOLE:0] "[.WebGL-0x12c]GL Driver Message (OpenGL, Performance, GL_CLOSE_PATH_NV, High): GPU stall due to ReadPixels (this message will no longer repeat)", source: file:///w/pagoda.html (0)
[1204/150120.696000:INFO:CONSOLE:136] "Uncaught ReferenceError: blr is not defined", source: file:///w/pagoda.html (136)
"#;
        let (errors, warnings) = collect_console(stderr);
        assert_eq!(errors.len(), 1, "errors: {errors:?}");
        assert!(errors[0].contains("blr is not defined"), "{errors:?}");
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        assert!(
            warnings[0].contains("Unsupported toneMapping"),
            "{warnings:?}"
        );
    }

    #[test]
    fn a_run_without_a_screenshot_keeps_its_console_and_costs_one_check() {
        let _env = env_lock();
        clear_verdict_cache();
        let dir = tempfile::tempdir().unwrap();
        let counter = dir.path().join("runs");
        // Logs the error that killed the page, then hangs past the budget: the
        // run that cannot judge still owes the caller what it learned.
        let browser = fake_browser(
            dir.path(),
            &format!(
                r#"{SHOT_ARG}
fs.appendFileSync({counter}, 'run\n');
fs.writeSync(2, '[1:2:3/4.5:INFO:CONSOLE:12] "Uncaught TypeError: scene.add is not a function", source: file:///page.html (12)\n');
Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10000);"#,
                counter = js_string(&counter.to_string_lossy())
            ),
        );
        std::env::set_var("OXAGENT_RENDER_CHECK_BROWSER", &browser);
        // The fake browser must finish process/pipe startup and log its console
        // line before the wall-clock budget expires even on a loaded host.
        std::env::set_var("OXAGENT_RENDER_CHECK_TIMEOUT_MS", "1200");
        std::fs::write(
            dir.path().join("page.html"),
            "<!doctype html><script>scene.add(1);</script>",
        )
        .unwrap();

        let outcome = check_html(dir.path(), "page.html", false, &[]);
        std::env::remove_var("OXAGENT_RENDER_CHECK_TIMEOUT_MS");

        assert!(outcome.inconclusive, "{outcome:?}");
        assert!(!outcome.rendered);
        assert!(
            outcome
                .console_errors
                .iter()
                .any(|line| line.contains("scene.add is not a function")),
            "the console line survives the timeout: {:?}",
            outcome.console_errors
        );
        let summary = outcome.summary();
        assert!(summary.contains("UNVERIFIED"), "{summary}");
        assert!(
            summary.contains("re-checking an unchanged file"),
            "the summary must not invite a blind retry: {summary}"
        );

        // The non-verdict is cached like any other answer, so the retry loop
        // an agent falls into costs a turn instead of another browser budget.
        let replay = check_html(dir.path(), "page.html", false, &[]);
        assert!(replay.cached, "{replay:?}");
        assert!(replay.inconclusive);
        assert_eq!(browser_runs(&counter), 1, "one browser run, not two");
    }

    #[test]
    fn an_unchanged_artifact_replays_its_verdict_without_a_browser() {
        let _env = env_lock();
        clear_verdict_cache();
        let dir = tempfile::tempdir().unwrap();
        let frame = dir.path().join("frame.png");
        checker_png(&frame);
        let counter = dir.path().join("runs");
        let browser = fake_browser(
            dir.path(),
            &format!(
                r#"{SHOT_ARG}
fs.appendFileSync({counter}, 'run\n');
fs.copyFileSync({frame}, out);"#,
                counter = js_string(&counter.to_string_lossy()),
                frame = js_string(&frame.to_string_lossy())
            ),
        );
        std::env::set_var("OXAGENT_RENDER_CHECK_BROWSER", &browser);
        let page = dir.path().join("page.html");
        std::fs::write(
            &page,
            "<!doctype html><body><script>const ok = 1;</script></body>",
        )
        .unwrap();

        let first = check_html(dir.path(), "page.html", false, &[]);
        assert!(first.rendered, "{first:?}");
        assert!(!first.cached);

        // Same bytes, asking for the frame this time: replayed, no browser.
        let second = check_html(dir.path(), "page.html", true, &[]);
        assert!(second.cached, "{second:?}");
        assert!(second.rendered);
        assert!(
            second.summary().contains("cached verdict"),
            "{}",
            second.summary()
        );
        assert_eq!(browser_runs(&counter), 1, "identical bytes ran one browser");
        assert!(
            dir.path().join(SCREENSHOT_DIR).join("page.png").is_file(),
            "a replayed verdict still delivers its frame"
        );

        // Different bytes are a different artifact: the entry does not apply.
        std::fs::write(
            &page,
            "<!doctype html><body><script>const ok = 2;</script></body>",
        )
        .unwrap();
        let third = check_html(dir.path(), "page.html", false, &[]);
        assert!(!third.cached, "changed bytes are a fresh check: {third:?}");
        assert_eq!(browser_runs(&counter), 2);
    }

    #[test]
    fn console_warnings_ride_along_without_failing_the_page() {
        let _env = env_lock();
        clear_verdict_cache();
        let dir = tempfile::tempdir().unwrap();
        let frame = dir.path().join("frame.png");
        checker_png(&frame);
        let counter = dir.path().join("runs");
        let browser = fake_browser(
            dir.path(),
            &format!(
                r#"{SHOT_ARG}
fs.appendFileSync({counter}, 'run\n');
fs.writeSync(2, '[1:2:3/4.5:INFO:CONSOLE:19458] "THREE.WebGLProgram: Unsupported toneMapping: undefined", source: file:///w/vendor/three.module.js (19458)\n');
fs.copyFileSync({frame}, out);"#,
                counter = js_string(&counter.to_string_lossy()),
                frame = js_string(&frame.to_string_lossy())
            ),
        );
        std::env::set_var("OXAGENT_RENDER_CHECK_BROWSER", &browser);
        std::fs::write(
            dir.path().join("page.html"),
            "<!doctype html><script>const ok = 1;</script>",
        )
        .unwrap();

        let outcome = check_html(dir.path(), "page.html", false, &[]);
        assert!(outcome.rendered, "a warning is not a failure: {outcome:?}");
        assert!(
            outcome.console_errors.is_empty(),
            "{:?}",
            outcome.console_errors
        );
        assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
        assert!(outcome.warnings[0].contains("Unsupported toneMapping"));
    }
}
