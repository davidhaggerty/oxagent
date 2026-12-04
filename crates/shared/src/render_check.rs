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

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// How long one artifact may take to load and screenshot before the browser
/// is killed.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the syntax gate may run before it is abandoned.
const SYNTAX_TIMEOUT: Duration = Duration::from_secs(15);
/// Screenshot viewport — the review window these artifacts compose for.
pub const VIEWPORT: (u32, u32) = (1280, 720);
/// Grayscale standard deviation below which the screenshot counts as blank.
const BLANK_STDDEV_THRESHOLD: f64 = 2.0;
/// Console error lines kept per check.
const MAX_REPORTED_ERRORS: usize = 8;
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
            return format!("{}: SYNTAX ERROR — {error}", self.file);
        }
        if !self.browser_available {
            return format!(
                "{}: not checked (no render-check browser on this machine)",
                self.file
            );
        }
        if self.inconclusive {
            return format!(
                "{}: UNVERIFIED — the render-check browser produced no screenshot within its budget (a page too slow for software GL, or a wedged one); not a verdict",
                self.file
            );
        }
        if self.rendered {
            return format!("{}: renders", self.file);
        }
        let mut summary = format!("{}: does NOT render", self.file);
        if self.blank {
            summary.push_str(" (blank page)");
        }
        if let Some(first) = self.console_errors.first() {
            summary.push_str(&format!(" — {first}"));
        }
        summary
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
    let home = std::env::var("HOME").ok()?;
    let cache = Path::new(&home).join(if cfg!(target_os = "macos") {
        "Library/Caches/ms-playwright"
    } else {
        ".cache/ms-playwright"
    });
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
            let binary = platform.path().join("chrome-headless-shell");
            if binary.is_file() {
                revisions.push((version, binary));
            }
        }
    }
    revisions
        .into_iter()
        .max_by_key(|(version, _)| *version)
        .map(|(_, binary)| binary)
}

/// Check one HTML file: syntax gate first, then the headless render.
/// Synchronous and blocking — callers run it off the async runtime.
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

    // Stage 1: the cheap parse gate. A script that cannot parse cannot run,
    // so there is no reason to pay for a browser.
    if let Some(syntax_error) = syntax_gate(&html) {
        return RenderOutcome {
            file: relative_path.to_string(),
            syntax_error: Some(syntax_error),
            browser_available: true,
            ..Default::default()
        };
    }

    // Stage 2: the real render.
    let Some(browser) = find_browser() else {
        return RenderOutcome::skipped(relative_path);
    };
    let scratch = std::env::temp_dir().join(format!(
        "oxmark-render-check-{}",
        uuid::Uuid::new_v4().simple()
    ));
    let shot = scratch.join("shot.png");
    let _ = fs::create_dir_all(&scratch);
    let url = format!("file://{}", absolute.display());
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
            "--virtual-time-budget=8000".into(),
            "--enable-logging=stderr".into(),
            "--v=0".into(),
            url,
        ],
        &shot,
    );

    let mut outcome = match result {
        Ok((console_errors, png)) => {
            let blank = is_blank(&png);
            let uncaught = console_errors
                .iter()
                .any(|line| line.contains("Uncaught") || line.contains("Failed to load module"));
            RenderOutcome {
                file: relative_path.to_string(),
                rendered: !blank && !uncaught,
                blank,
                syntax_error: None,
                console_errors,
                browser_available: true,
                inconclusive: false,
                screenshot: None,
            }
        }
        Err(error) => RenderOutcome {
            file: relative_path.to_string(),
            console_errors: vec![error],
            browser_available: true,
            inconclusive: true,
            ..Default::default()
        },
    };

    // Screenshots live in the workspace so a vision model can be handed the
    // image on a later turn (and the operator can look at it).
    if capture_screenshot {
        let stem = Path::new(relative_path)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "artifact".to_string());
        let target_dir = workspace.join(SCREENSHOT_DIR);
        if fs::create_dir_all(&target_dir).is_ok()
            && fs::copy(&shot, target_dir.join(format!("{stem}.png"))).is_ok()
        {
            outcome.screenshot = Some(format!("{SCREENSHOT_DIR}/{stem}.png"));
        }
    }
    let _ = fs::remove_dir_all(&scratch);
    outcome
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
        let body_start = open + tag_end + 1;
        let Some(close) = lower[body_start..].find("</script") else {
            // An unterminated script still executes at EOF; judge its body.
            bodies.push(html[body_start..].to_string());
            break;
        };
        bodies.push(html[body_start..body_start + close].to_string());
        cursor = body_start + close;
    }
    bodies
        .into_iter()
        .filter(|body| !body.trim().is_empty())
        .collect()
}

/// Run a browser, bound it by [`CHECK_TIMEOUT`], and collect console errors
/// plus the screenshot bytes.
fn run_browser(
    browser: &Path,
    args: &[String],
    screenshot: &Path,
) -> Result<(Vec<String>, Vec<u8>), String> {
    let mut child = Command::new(browser)
        .args(args)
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
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() > CHECK_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(format!("render-check browser wait failed: {error}")),
        }
    }
    let stderr_text = reader
        .join()
        .unwrap_or_else(|_| "render-check stderr reader panicked".to_string());
    let console_errors = collect_console_errors(&stderr_text);
    let png = fs::read(screenshot).map_err(|_| {
        format!(
            "the browser produced no screenshot within its {}s budget (a page too slow for \
             software GL, or a wedged one)",
            CHECK_TIMEOUT.as_secs()
        )
    })?;
    Ok((console_errors, png))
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

/// Pull console error lines out of chrome's stderr logging.
fn collect_console_errors(stderr: &str) -> Vec<String> {
    let mut errors = Vec::new();
    for line in stderr.lines() {
        let relevant = line.contains("Uncaught")
            || line.contains("Failed to load module")
            || line.contains("ERROR:console")
            || line.contains("ERR_NAME_NOT_RESOLVED")
            || line.contains("ERR_INTERNET_DISCONNECTED");
        if !relevant || errors.len() >= MAX_REPORTED_ERRORS {
            continue;
        }
        let trimmed = line.trim();
        let mut owned: String = trimmed.chars().take(MAX_ERROR_LINE_CHARS).collect();
        if owned.len() < trimmed.len() {
            owned.push('…');
        }
        errors.push(owned);
    }
    errors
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
}
