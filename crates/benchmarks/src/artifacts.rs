//! Benchmark cell artifacts — the durable copy of what a cell produced.
//!
//! A cell's isolated workspace is disposable by design: `teardown_benchmark_workspaces`
//! removes it on terminal state, and receipts keep only the diff. That is fine
//! for text-graded suites and useless for a *visual* one, where the whole point
//! is a person looking at the artifact after the run. So before teardown the
//! runner captures the cell's changed files here, under a durable root outside
//! the temp workspace tree, and the gateway serves them to the app.
//!
//! Layout (one directory per cell, files mirroring their workspace paths), under
//! a root that is the config dir's **sibling** — never inside it:
//!
//! ```text
//! <config dir's parent>/oxagent-artifacts/<run_id>/<task_run_id>/
//!     manifest.json
//!     pagoda.vox.json
//!     src/scene.js
//! ```
//!
//! Bounds are explicit because the source is model output: a per-file cap, a
//! per-cell byte budget, a file count ceiling, and a mime allowlist. Anything
//! outside the bounds is *listed as skipped with its reason* rather than
//! silently dropped — an operator judging an artifact needs to know the view is
//! complete or why it is not.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use shared::error::{Error, Result};

use crate::workspace_isolation::safe_component;

/// Directory name of the store, resolved as the config dir's **sibling**.
/// Exported so the gateway, the runner, and the docs name the store once.
///
/// Deliberately not inside the config dir: that directory is masked operator
/// state, and a non-secret tree kept there either widens the full-access read
/// grant (a hole in the strongest read boundary the runtime has) or forces
/// every client — the CLI, the film skill's scripts — to route around the mask
/// to read a captured page.
pub const ARTIFACTS_DIR: &str = "oxagent-artifacts";

/// The store's name while it lived inside the config dir. Only
/// [`migrate_legacy_root`] reads it.
pub const LEGACY_ARTIFACTS_DIR: &str = "benchmark-artifacts";

/// A single artifact's byte ceiling.
pub const MAX_ARTIFACT_BYTES: u64 = 4 * 1024 * 1024;
/// The whole cell's byte budget.
pub const MAX_CELL_BYTES: u64 = 16 * 1024 * 1024;
/// How many files one cell may capture.
pub const MAX_CELL_FILES: usize = 64;
/// How much artifact text the list route inlines for a client that wants to
/// render without a second round trip (the gallery's path).
pub const MAX_INLINE_BYTES: u64 = 512 * 1024;

/// One capture's bounds. [`Default`] is the shipped ceiling; a test can shrink
/// it to exercise the ordering rules without writing megabytes to a temp dir.
#[derive(Debug, Clone, Copy)]
struct CaptureBudget {
    bytes: u64,
    files: usize,
    artifact: u64,
}

impl Default for CaptureBudget {
    fn default() -> Self {
        Self {
            bytes: MAX_CELL_BYTES,
            files: MAX_CELL_FILES,
            artifact: MAX_ARTIFACT_BYTES,
        }
    }
}

/// The manifest file name inside a cell directory (never listed as an artifact
/// and never executable content).
pub const MANIFEST_FILE: &str = "manifest.json";

/// One captured file, as listed to clients.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CapturedArtifact {
    /// Workspace-relative path, exactly as the receipt recorded it.
    pub path: String,
    pub size: u64,
    pub mime: String,
    /// True for a file the task's fixture put in the cell rather than one the
    /// agent wrote. The page may import it (`./vendor/three.module.js`), so the
    /// bytes have to travel with the artifact — but the file list must not read
    /// as if the model produced it.
    #[serde(default)]
    pub fixture: bool,
}

/// A changed path the capture refused, with the reason (surfaced to the
/// operator — a partial view must say why it is partial).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkippedArtifact {
    pub path: String,
    pub reason: String,
}

/// The per-cell manifest written at capture time.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CellManifest {
    /// RFC3339 stamp of the capture.
    pub captured_at: String,
    pub files: Vec<CapturedArtifact>,
    #[serde(default)]
    pub skipped: Vec<SkippedArtifact>,
    /// True when the cell's workspace existed at capture time. A false here
    /// means "no artifacts were captured", not "the cell produced nothing" —
    /// the difference matters when a run predates artifact capture.
    #[serde(default)]
    pub workspace_present: bool,
}

/// The durable artifacts root for a config dir: its sibling directory.
pub fn artifacts_root(config_dir: &Path) -> PathBuf {
    config_dir
        .parent()
        .unwrap_or(config_dir)
        .join(ARTIFACTS_DIR)
}

/// Finish the move of a store written by a build that kept it inside the config
/// dir.
///
/// Returns the legacy path when part of the store could not be moved, so the
/// caller can report "older captures are still in the masked dir" instead of
/// reading an empty store and calling it a run with no pictures.
///
/// The whole tree moves as one rename on the common path — same volume, so it is
/// atomic. A new root that already exists means a build from before the move
/// captured again after it, and the remaining runs are taken one run directory
/// at a time: run ids are unique, so that is a move and never a merge, and a run
/// directory in both roots is reported rather than resolved by picking a
/// silent winner.
pub fn migrate_legacy_root(config_dir: &Path) -> Option<PathBuf> {
    let legacy = config_dir.join(LEGACY_ARTIFACTS_DIR);
    // A symlink here is an alias, not a capture tree: a store that already points
    // at the new root needs only the link removed, and one pointing anywhere else
    // is reported rather than moved through.
    if std::fs::symlink_metadata(&legacy).is_ok_and(|meta| meta.file_type().is_symlink()) {
        let root = artifacts_root(config_dir);
        if let (Ok(link), Ok(target)) =
            (std::fs::canonicalize(&legacy), std::fs::canonicalize(&root))
        {
            if link == target {
                let _ = std::fs::remove_file(&legacy);
                tracing::info!(
                    alias = %legacy.display(),
                    to = %root.display(),
                    "removed an alias to the move-out artifact store"
                );
                return None;
            }
        }
        return Some(legacy);
    }
    if !legacy.is_dir() {
        return None;
    }
    let root = artifacts_root(config_dir);
    if !root.exists() && std::fs::rename(&legacy, &root).is_ok() {
        tracing::info!(
            from = %legacy.display(),
            to = %root.display(),
            "moved the benchmark artifact store out of the config dir"
        );
        return None;
    }
    if std::fs::create_dir_all(&root).is_err() {
        return Some(legacy);
    }
    let Ok(entries) = std::fs::read_dir(&legacy) else {
        return Some(legacy);
    };
    let mut stranded = 0usize;
    for entry in entries.flatten() {
        let from = entry.path();
        let Some(name) = from.file_name() else {
            continue;
        };
        if !from.is_dir() {
            continue;
        }
        let to = root.join(name);
        if to.exists() || std::fs::rename(&from, &to).is_err() {
            stranded += 1;
        }
    }
    if stranded > 0 {
        return Some(legacy);
    }
    // Emptied run by run: the directory itself is the last thing holding the
    // mask open, and a later capture from an old build simply recreates it.
    let _ = std::fs::remove_dir(&legacy);
    tracing::info!(
        from = %legacy.display(),
        to = %root.display(),
        "moved the remaining benchmark runs out of the config dir"
    );
    None
}

/// One cell's artifact directory.
pub fn cell_dir(root: &Path, run_id: &str, task_run_id: &str) -> PathBuf {
    root.join(safe_component(run_id))
        .join(safe_component(task_run_id))
}

/// Reject anything that could escape the cell directory before it is ever
/// touched: absolute paths, `..`, and (defensively) any non-normal component.
fn safe_relative_path(path: &str) -> Result<PathBuf> {
    let trimmed = path.trim().trim_start_matches("./");
    if trimmed.is_empty() {
        return Err(Error::Benchmark("artifact path is empty".to_string()));
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Err(Error::Benchmark(format!(
            "artifact path '{path}' must be workspace-relative"
        )));
    }
    let mut normalized = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            _ => {
                return Err(Error::Benchmark(format!(
                    "artifact path '{path}' escapes the cell directory"
                )))
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(Error::Benchmark("artifact path is empty".to_string()));
    }
    Ok(normalized)
}

/// Content type by extension. The allowlist is the capture gate: a type not
/// named here is skipped rather than stored as an opaque blob, because these
/// bytes are served back to a webview.
pub fn mime_for(path: &str) -> Option<&'static str> {
    let extension = Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    Some(match extension.as_str() {
        "json" => "application/json",
        "js" | "mjs" | "cjs" => "text/javascript",
        "ts" | "tsx" | "jsx" => "text/plain",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "md" => "text/markdown",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "txt" | "log" | "yaml" | "yml" | "toml" | "py" | "rs" | "sh" => "text/plain",
        "glsl" | "frag" | "vert" | "obj" | "vox" => "text/plain",
        _ => return None,
    })
}

/// Whether a mime is text (safe to inline; the gallery path only inlines these).
pub fn is_text_mime(mime: &str) -> bool {
    mime.starts_with("text/") || mime == "application/json" || mime == "image/svg+xml"
}

/// The documents a cell delivered plus every local file they resolve,
/// transitively — the list that has to survive the byte budget or the artifact
/// is unviewable. A page usually imports one entry module that imports the rest,
/// so this follows imports through source files, not just the HTML.
fn import_graph(
    workspace: &Path,
    changed_files: &[String],
    fixture_files: &[String],
    budget: CaptureBudget,
) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    for path in changed_files.iter().chain(fixture_files.iter()) {
        if mime_for(path) == Some("text/html") && visited.insert(path.clone()) {
            order.push(path.clone());
            queue.push_back(path.clone());
        }
    }
    while let Some(path) = queue.pop_front() {
        let source = workspace.join(path.trim_start_matches("./"));
        let Ok(metadata) = std::fs::metadata(&source) else {
            continue;
        };
        let Some(mime) = mime_for(&path) else {
            continue;
        };
        // Scanning a file needs its bytes: skip what the capture could not store
        // anyway, and anything that is not text.
        if !metadata.is_file() || metadata.len() > budget.artifact || !is_text_mime(mime) {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(&source) else {
            continue;
        };
        for dependency in shared::render_check::local_dependencies(workspace, &body, &path) {
            if visited.insert(dependency.clone()) {
                order.push(dependency.clone());
                queue.push_back(dependency);
            }
        }
    }
    order
}

/// Capture a finished cell's changed files into its artifact directory.
///
/// Best-effort by design: a cell that produced nothing (or whose workspace was
/// already gone) writes a manifest saying so and returns an empty list — the
/// run's verdict must never depend on artifact capture succeeding. Every refusal
/// is recorded with its reason.
pub fn capture_cell_artifacts(
    root: &Path,
    run_id: &str,
    task_run_id: &str,
    workspace: Option<&Path>,
    changed_files: &[String],
    fixture_files: &[String],
) -> Result<CellManifest> {
    capture_cell_artifacts_with(
        root,
        run_id,
        task_run_id,
        workspace,
        changed_files,
        fixture_files,
        CaptureBudget::default(),
    )
}

#[allow(clippy::too_many_arguments)]
fn capture_cell_artifacts_with(
    root: &Path,
    run_id: &str,
    task_run_id: &str,
    workspace: Option<&Path>,
    changed_files: &[String],
    fixture_files: &[String],
    budget: CaptureBudget,
) -> Result<CellManifest> {
    let mut manifest = CellManifest {
        captured_at: chrono::Utc::now().to_rfc3339(),
        files: Vec::new(),
        skipped: Vec::new(),
        workspace_present: workspace.is_some_and(|path| path.is_dir()),
    };
    let directory = cell_dir(root, run_id, task_run_id);
    std::fs::create_dir_all(&directory).map_err(|error| {
        Error::Benchmark(format!(
            "creating artifact dir {}: {error}",
            directory.display()
        ))
    })?;

    let Some(workspace) = workspace.filter(|path| path.is_dir()) else {
        write_manifest(&directory, &manifest)?;
        return Ok(manifest);
    };

    let mut total = 0_u64;
    // The page's import graph goes first: a capture that spends the budget on a
    // fixture asset that merely sorts earlier (an `avatar/` tree before
    // `vendor/`) leaves the page importing a file the artifact does not carry,
    // which previews as a blank pane. Then the agent's own output, then the
    // rest of the fixture. A path in both lists is counted once, as changed.
    let changed_set: std::collections::HashSet<&str> =
        changed_files.iter().map(String::as_str).collect();
    let fixture_set: std::collections::HashSet<&str> =
        fixture_files.iter().map(String::as_str).collect();
    let fixture_flag = |path: &str| fixture_set.contains(path) && !changed_set.contains(path);
    let mut ordered: Vec<(String, bool)> =
        import_graph(workspace, changed_files, fixture_files, budget)
            .into_iter()
            .map(|path| {
                let fixture = fixture_flag(path.as_str());
                (path, fixture)
            })
            .collect();
    ordered.extend(changed_files.iter().map(|path| (path.clone(), false)));
    ordered.extend(
        fixture_files
            .iter()
            .map(|path| (path.clone(), fixture_flag(path.as_str()))),
    );

    let mut copied: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (path, fixture) in &ordered {
        if !copied.insert(path.clone()) {
            continue;
        }
        if manifest.files.len() >= budget.files {
            manifest.skipped.push(SkippedArtifact {
                path: path.clone(),
                reason: format!("cell artifact budget is {} files", budget.files),
            });
            continue;
        }
        let relative = match safe_relative_path(path) {
            Ok(relative) => relative,
            Err(error) => {
                manifest.skipped.push(SkippedArtifact {
                    path: path.clone(),
                    reason: error.to_string(),
                });
                continue;
            }
        };
        let Some(mime) = mime_for(&relative.to_string_lossy()) else {
            manifest.skipped.push(SkippedArtifact {
                path: path.clone(),
                reason: "unsupported file type for artifact preview".to_string(),
            });
            continue;
        };
        let source = workspace.join(&relative);
        let metadata = match std::fs::metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) => {
                manifest.skipped.push(SkippedArtifact {
                    path: path.clone(),
                    reason: format!("unreadable: {error}"),
                });
                continue;
            }
        };
        if !metadata.is_file() {
            manifest.skipped.push(SkippedArtifact {
                path: path.clone(),
                reason: "not a regular file".to_string(),
            });
            continue;
        }
        if metadata.len() > budget.artifact {
            manifest.skipped.push(SkippedArtifact {
                path: path.clone(),
                reason: format!("larger than the {}-byte artifact cap", budget.artifact),
            });
            continue;
        }
        if total + metadata.len() > budget.bytes {
            manifest.skipped.push(SkippedArtifact {
                path: path.clone(),
                reason: format!("cell artifact budget is {} bytes", budget.bytes),
            });
            continue;
        }
        let bytes = match std::fs::read(&source) {
            Ok(bytes) => bytes,
            Err(error) => {
                manifest.skipped.push(SkippedArtifact {
                    path: path.clone(),
                    reason: format!("unreadable: {error}"),
                });
                continue;
            }
        };
        let destination = directory.join(&relative);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                Error::Benchmark(format!("creating {}: {error}", parent.display()))
            })?;
        }
        std::fs::write(&destination, &bytes).map_err(|error| {
            Error::Benchmark(format!("writing {}: {error}", destination.display()))
        })?;
        total += bytes.len() as u64;
        manifest.files.push(CapturedArtifact {
            path: relative.to_string_lossy().replace('\\', "/"),
            size: bytes.len() as u64,
            mime: mime.to_string(),
            fixture: *fixture,
        });
    }

    // A page that names a file the capture does not serve — or a host a sealed
    // run cannot reach — opens as a blank pane for whoever reviews it. Record
    // that beside the refusals, so the artifact list says why before anyone
    // clicks instead of leaving an empty frame with no explanation.
    let mut unresolved = Vec::new();
    for artifact in &manifest.files {
        if artifact.mime != "text/html" {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(directory.join(&artifact.path)) else {
            continue;
        };
        if let Some(reason) =
            shared::render_check::unservable_import(&directory, &body, &artifact.path, &[])
        {
            unresolved.push(SkippedArtifact {
                path: artifact.path.clone(),
                reason,
            });
        }
    }
    manifest.skipped.extend(unresolved);

    write_manifest(&directory, &manifest)?;
    Ok(manifest)
}

/// The cell-relative files a task's fixture gave the cell, so a capture can
/// carry the library the page imports (`./vendor/three.module.js`) beside the
/// page itself. Dotfiles are skipped: `.git` is plumbing and a `.gitignore` is
/// neither viewable nor worth a manifest row.
///
/// A cell's workspace *is* the fixture tree: `prepare_workspace` makes a
/// worktree or copy of the fixture directory the cell root, so the files the
/// brief names live at `<cell>/vendor/…`, never at `<cell>/fixtures/<ref>/…`.
/// Both layouts are enumerated — the nested one first, because an inline or
/// hand-authored fixture can legitimately keep its files there — or a capture
/// ships a page whose import 404s and the artifact previews blank.
pub fn fixture_file_list(workspace: &Path, fixture_ref: Option<&str>) -> Vec<String> {
    // An inline task has no fixture: its cell *is* the configured workspace,
    // and sweeping that root would copy the operator's own tree into the
    // artifact store. Only a declared workspace fixture gets the root fallback.
    let Some(reference) = fixture_ref.map(str::trim).filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    let nested = workspace.join(reference.trim_start_matches("./"));
    if nested.is_dir() {
        collect_fixture_files(&nested, workspace, &mut files);
    }
    if files.is_empty() {
        collect_fixture_files(workspace, workspace, &mut files);
    }
    files.sort();
    files.dedup();
    files
}

/// Entries one fixture walk may visit. A cell root that is a whole repo (a
/// `fixture_ref` of `.`) would otherwise walk the entire tree for a list the
/// capture caps at [`MAX_CELL_FILES`] anyway.
const MAX_FIXTURE_WALK_ENTRIES: usize = 512;

fn collect_fixture_files(directory: &Path, workspace: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_FIXTURE_WALK_ENTRIES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_FIXTURE_WALK_ENTRIES {
            return;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => collect_fixture_files(&path, workspace, out),
            Ok(kind) if kind.is_file() => {
                if let Ok(relative) = path.strip_prefix(workspace) {
                    out.push(relative.to_string_lossy().replace('\\', "/"));
                }
            }
            _ => {}
        }
    }
}

fn write_manifest(directory: &Path, manifest: &CellManifest) -> Result<()> {
    let body = serde_json::to_string_pretty(manifest)
        .map_err(|error| Error::Benchmark(format!("serializing artifact manifest: {error}")))?;
    let path = directory.join(MANIFEST_FILE);
    std::fs::write(&path, body)
        .map_err(|error| Error::Benchmark(format!("writing {}: {error}", path.display())))
}

/// Read a cell's manifest, or `None` when no capture exists for it (a run from
/// before artifact capture, or a cell whose workspace never materialized).
pub fn read_cell_manifest(
    root: &Path,
    run_id: &str,
    task_run_id: &str,
) -> Result<Option<CellManifest>> {
    let path = cell_dir(root, run_id, task_run_id).join(MANIFEST_FILE);
    let body = match std::fs::read_to_string(&path) {
        Ok(body) => body,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Error::Benchmark(format!(
                "reading {}: {error}",
                path.display()
            )))
        }
    };
    let manifest: CellManifest = serde_json::from_str(&body)
        .map_err(|error| Error::Benchmark(format!("parsing {}: {error}", path.display())))?;
    Ok(Some(manifest))
}

/// Resolve one artifact inside a cell directory. Every component is
/// re-validated here (the manifest is a file on disk, not a trust anchor) and
/// the result must still be inside the cell dir after canonicalization, so a
/// symlink planted by a cell cannot widen the read.
pub fn artifact_path(root: &Path, run_id: &str, task_run_id: &str, path: &str) -> Result<PathBuf> {
    let directory = cell_dir(root, run_id, task_run_id);
    let relative = safe_relative_path(path)?;
    if relative == Path::new(MANIFEST_FILE) {
        return Err(Error::Benchmark(
            "the artifact manifest is not a viewable artifact".to_string(),
        ));
    }
    let candidate = directory.join(&relative);
    let resolved = candidate.canonicalize().map_err(|error| {
        Error::Benchmark(format!("artifact '{path}' is not available: {error}"))
    })?;
    let base = directory
        .canonicalize()
        .map_err(|error| Error::Benchmark(format!("artifact dir is not available: {error}")))?;
    if !resolved.starts_with(&base) {
        return Err(Error::Benchmark(format!(
            "artifact '{path}' escapes the cell directory"
        )));
    }
    if !resolved.is_file() {
        return Err(Error::Benchmark(format!("artifact '{path}' is not a file")));
    }
    Ok(resolved)
}

/// Read one artifact's bytes plus its mime.
pub fn read_cell_artifact(
    root: &Path,
    run_id: &str,
    task_run_id: &str,
    path: &str,
) -> Result<(Vec<u8>, String)> {
    let resolved = artifact_path(root, run_id, task_run_id, path)?;
    let metadata = std::fs::metadata(&resolved)
        .map_err(|error| Error::Benchmark(format!("stat artifact '{path}': {error}")))?;
    if metadata.len() > MAX_ARTIFACT_BYTES {
        return Err(Error::Benchmark(format!(
            "artifact '{path}' exceeds the {MAX_ARTIFACT_BYTES}-byte read cap"
        )));
    }
    let bytes = std::fs::read(&resolved)
        .map_err(|error| Error::Benchmark(format!("reading artifact '{path}': {error}")))?;
    let mime = mime_for(path)
        .unwrap_or("application/octet-stream")
        .to_string();
    Ok((bytes, mime))
}

/// Build a self-contained viewer page for a voxel artifact, reusing the viewer
/// bundled with this crate (`assets/voxel-viewer.html`): one renderer, so an
/// artifact opened as an app canvas tab and the same artifact opened from a
/// fixture look identical — same camera, same shading, same rotate/swap
/// controls. The asset lives in the crate rather than in a shipped fixture so
/// an operator-authored voxel suite keeps the viewer without a public suite
/// carrying it.
///
/// `None` when the artifact is not voxel data (no `blocks` array): the caller
/// then stores the file as-is rather than pretending it can render it.
pub fn voxel_viewer_document(model_json: &str, title: &str) -> Option<String> {
    const VIEWER: &str = include_str!("../assets/voxel-viewer.html");
    let model: serde_json::Value = serde_json::from_str(model_json).ok()?;
    if !model.get("blocks").is_some_and(serde_json::Value::is_array) {
        return None;
    }
    // A `</script` inside the payload would end the injecting script early; the
    // escape is cosmetic to JSON and fatal to the page without it.
    let payload = serde_json::to_string(&model).ok()?.replace("</", "<\\/");
    let title = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    Some(
        VIEWER
            .replacen(
                "<body>",
                &format!("<body>\n<script>window.__VOXEL_MODEL__ = {payload};</script>"),
                1,
            )
            .replacen(
                "<title>voxel pagoda viewer</title>",
                &format!("<title>{title}</title>"),
                1,
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn workspace_with(files: &[(&str, &str)]) -> tempfile::TempDir {
        let workspace = tempdir().unwrap();
        for (path, body) in files {
            let target = workspace.path().join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(target, body).unwrap();
        }
        workspace
    }

    #[test]
    fn artifacts_root_is_a_sibling_of_the_config_dir() {
        let base = tempdir().unwrap();
        let config_dir = base.path().join("oxagent");
        let root = artifacts_root(&config_dir);
        assert_eq!(root, base.path().join(ARTIFACTS_DIR));
        assert!(
            !root.starts_with(&config_dir),
            "the store must never live inside masked operator state: {}",
            root.display()
        );
    }

    #[test]
    fn legacy_in_config_dir_store_moves_out_once() {
        let base = tempdir().unwrap();
        let config_dir = base.path().join("oxagent");
        let legacy_root = config_dir.join(LEGACY_ARTIFACTS_DIR);
        let cell = cell_dir(&legacy_root, "run-1", "run-1:agent:pagoda");
        std::fs::create_dir_all(&cell).unwrap();
        std::fs::write(
            cell.join(MANIFEST_FILE),
            "{\"captured_at\":\"\",\"files\":[]}",
        )
        .unwrap();

        assert_eq!(migrate_legacy_root(&config_dir), None);
        assert!(
            !config_dir.join(LEGACY_ARTIFACTS_DIR).exists(),
            "the legacy tree must be gone after the move"
        );
        let manifest =
            read_cell_manifest(&artifacts_root(&config_dir), "run-1", "run-1:agent:pagoda")
                .unwrap()
                .expect("a moved manifest stays readable at the new root");
        assert!(manifest.files.is_empty());
        // Idempotent: nothing left to move, and a second call is not an error.
        assert_eq!(migrate_legacy_root(&config_dir), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_the_new_root_is_retired_not_moved_through() {
        let base = tempdir().unwrap();
        let config_dir = base.path().join("oxagent");
        let root = artifacts_root(&config_dir);
        std::fs::create_dir_all(cell_dir(&root, "run-1", "run-1:agent:pagoda")).unwrap();
        std::fs::create_dir_all(&config_dir).unwrap();
        let legacy = config_dir.join(LEGACY_ARTIFACTS_DIR);
        std::os::unix::fs::symlink(&root, &legacy).unwrap();

        // An alias onto the new root holds no captures of its own: retiring it
        // must not walk into the store it points at.
        assert_eq!(migrate_legacy_root(&config_dir), None);
        assert!(
            std::fs::symlink_metadata(&legacy).is_err(),
            "the alias must be removed"
        );
        assert!(
            cell_dir(&root, "run-1", "run-1:agent:pagoda").is_dir(),
            "the runs behind the alias must be untouched"
        );

        // An alias to somewhere else is reported, never moved through.
        let elsewhere = base.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &legacy).unwrap();
        assert_eq!(migrate_legacy_root(&config_dir), Some(legacy.clone()));
        assert!(std::fs::symlink_metadata(&legacy).is_ok());
    }

    #[test]
    fn an_existing_new_root_takes_the_runs_it_does_not_hold() {
        let base = tempdir().unwrap();
        let config_dir = base.path().join("oxagent");
        let legacy_root = config_dir.join(LEGACY_ARTIFACTS_DIR);
        let root = artifacts_root(&config_dir);
        // A build from before the move captured run-a; the new root was created
        // when run-b was captured after it.
        let legacy_cell = cell_dir(&legacy_root, "run-a", "run-a:agent:pagoda");
        std::fs::create_dir_all(&legacy_cell).unwrap();
        std::fs::write(
            legacy_cell.join(MANIFEST_FILE),
            "{\"captured_at\":\"\",\"files\":[]}",
        )
        .unwrap();
        let new_cell = cell_dir(&root, "run-b", "run-b:agent:pagoda");
        std::fs::create_dir_all(&new_cell).unwrap();
        std::fs::write(
            new_cell.join(MANIFEST_FILE),
            "{\"captured_at\":\"\",\"files\":[]}",
        )
        .unwrap();

        assert_eq!(migrate_legacy_root(&config_dir), None);
        assert!(
            read_cell_manifest(&root, "run-a", "run-a:agent:pagoda")
                .unwrap()
                .is_some(),
            "the older run is served from the new root after the move"
        );
        assert!(
            read_cell_manifest(&root, "run-b", "run-b:agent:pagoda")
                .unwrap()
                .is_some(),
            "the run already at the new root is untouched"
        );
        assert!(
            !config_dir.join(LEGACY_ARTIFACTS_DIR).exists(),
            "an emptied legacy tree is removed"
        );
    }

    #[test]
    fn a_run_directory_in_both_roots_is_reported_not_merged() {
        let base = tempdir().unwrap();
        let config_dir = base.path().join("oxagent");
        let legacy_root = config_dir.join(LEGACY_ARTIFACTS_DIR);
        let root = artifacts_root(&config_dir);
        for (store, cell_id) in [(&legacy_root, "run-a:old"), (&root, "run-a:new")] {
            let cell = cell_dir(store, "run-a", cell_id);
            std::fs::create_dir_all(&cell).unwrap();
            std::fs::write(
                cell.join(MANIFEST_FILE),
                "{\"captured_at\":\"\",\"files\":[]}",
            )
            .unwrap();
        }

        assert_eq!(
            migrate_legacy_root(&config_dir),
            Some(config_dir.join(LEGACY_ARTIFACTS_DIR)),
            "a run held by both roots is reported, so the operator hears about it"
        );
        assert!(
            read_cell_manifest(&root, "run-a", "run-a:new")
                .unwrap()
                .is_some(),
            "the new root keeps its own copy"
        );
        assert!(
            read_cell_manifest(&root, "run-a", "run-a:old")
                .unwrap()
                .is_none(),
            "cells are never merged into a run directory the new root owns"
        );
    }

    #[test]
    fn capture_copies_changed_files_and_writes_a_manifest() {
        let root = tempdir().unwrap();
        let workspace =
            workspace_with(&[("pagoda.vox.json", "{\"version\":1}"), ("notes.md", "# hi")]);
        let changed = vec!["pagoda.vox.json".to_string(), "notes.md".to_string()];
        let manifest = capture_cell_artifacts(
            root.path(),
            "run-1",
            "run-1:agent:pagoda",
            Some(workspace.path()),
            &changed,
            &[],
        )
        .unwrap();
        assert!(manifest.workspace_present);
        assert_eq!(manifest.files.len(), 2);
        assert!(manifest.skipped.is_empty());
        let listed = read_cell_manifest(root.path(), "run-1", "run-1:agent:pagoda")
            .unwrap()
            .expect("manifest");
        assert_eq!(listed.files, manifest.files);
        let (bytes, mime) = read_cell_artifact(
            root.path(),
            "run-1",
            "run-1:agent:pagoda",
            "pagoda.vox.json",
        )
        .unwrap();
        assert_eq!(mime, "application/json");
        assert_eq!(bytes, b"{\"version\":1}");
    }

    #[test]
    fn capture_skips_unsupported_and_escaping_paths_with_reasons() {
        let root = tempdir().unwrap();
        let workspace = workspace_with(&[("data.bin", "binary"), ("ok.json", "{}")]);
        let changed = vec![
            "data.bin".to_string(),
            "../escape.json".to_string(),
            "ok.json".to_string(),
        ];
        let manifest = capture_cell_artifacts(
            root.path(),
            "run-2",
            "run-2:agent:t",
            Some(workspace.path()),
            &changed,
            &[],
        )
        .unwrap();
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].path, "ok.json");
        let reasons: Vec<&str> = manifest
            .skipped
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert!(reasons.contains(&"data.bin"));
        assert!(reasons.contains(&"../escape.json"));
        assert!(manifest
            .skipped
            .iter()
            .any(|entry| entry.reason.contains("unsupported file type")));
        assert!(manifest
            .skipped
            .iter()
            .any(|entry| entry.reason.contains("escapes the cell directory")));
    }

    #[test]
    fn capture_carries_the_fixture_files_beside_the_artifact() {
        // A page that imports its vendored library is only viewable if the
        // library travels with it. The manifest marks those rows so the file
        // list never reads as if the model wrote three.js.
        let root = tempdir().unwrap();
        let workspace = workspace_with(&[
            ("pagoda.html", "<html></html>"),
            (
                "fixtures/jade-pagoda-garden/vendor/three.module.js",
                "export {};",
            ),
            ("fixtures/jade-pagoda-garden/.gitignore", "ignored"),
        ]);
        let fixtures = fixture_file_list(workspace.path(), Some("fixtures/jade-pagoda-garden"));
        assert_eq!(
            fixtures,
            vec!["fixtures/jade-pagoda-garden/vendor/three.module.js".to_string()],
            "dotfiles are plumbing, not artifacts"
        );
        let manifest = capture_cell_artifacts(
            root.path(),
            "run-5",
            "run-5:agent:t",
            Some(workspace.path()),
            &["pagoda.html".to_string()],
            &fixtures,
        )
        .unwrap();
        let page = manifest
            .files
            .iter()
            .find(|file| file.path == "pagoda.html")
            .expect("the agent's page is captured");
        assert!(!page.fixture);
        let library = manifest
            .files
            .iter()
            .find(|file| file.path.ends_with("three.module.js"))
            .expect("the vendored library must travel with the page");
        assert!(
            library.fixture,
            "a fixture row is marked so the list stays honest"
        );
        assert_eq!(library.mime, "text/javascript");
        // The bytes are really there, beside the page they serve.
        assert!(cell_dir(root.path(), "run-5", "run-5:agent:t")
            .join("fixtures/jade-pagoda-garden/vendor/three.module.js")
            .is_file());
    }

    #[test]
    fn cell_root_layout_still_carries_the_vendored_library() {
        // The regression this fix exists for: a workspace fixture's cell
        // workspace IS the fixture directory, so the library sits at
        // `<cell>/vendor/…` while the brief's `fixtures/<ref>/…` path does not
        // exist. Enumerating only the nested path captured 17 HTML files and
        // no library, and every preview opened blank.
        let root = tempdir().unwrap();
        let workspace = workspace_with(&[
            ("pagoda.html", "<html></html>"),
            ("README.md", "# vendored"),
            ("vendor/three.module.js", "export const REVISION = '169';"),
            ("vendor/OrbitControls.js", "export {};"),
            (".gitignore", "ignored"),
        ]);
        let fixtures = fixture_file_list(workspace.path(), Some("fixtures/jade-pagoda-garden"));
        assert_eq!(
            fixtures,
            vec![
                "README.md".to_string(),
                "pagoda.html".to_string(),
                "vendor/OrbitControls.js".to_string(),
                "vendor/three.module.js".to_string(),
            ],
            "the cell root is the fixture tree: every non-dot file belongs to it"
        );
        let manifest = capture_cell_artifacts(
            root.path(),
            "run-6",
            "run-6:agent:t",
            Some(workspace.path()),
            &["pagoda.html".to_string()],
            &fixtures,
        )
        .unwrap();
        let library = manifest
            .files
            .iter()
            .find(|file| file.path == "vendor/three.module.js")
            .expect("the library the page imports must travel with it");
        assert!(library.fixture);
        // The page stays the agent's file even though the root walk lists it.
        assert!(
            !manifest
                .files
                .iter()
                .find(|file| file.path == "pagoda.html")
                .expect("page captured")
                .fixture,
            "a path in both lists is recorded once, as the agent's"
        );
        assert!(cell_dir(root.path(), "run-6", "run-6:agent:t")
            .join("vendor/three.module.js")
            .is_file());
    }

    #[test]
    fn capture_records_a_page_whose_import_it_cannot_serve() {
        // The artifact that opens blank: the page names its own library and the
        // capture does not carry it. The manifest has to say so, or the reviewer
        // gets an empty frame with no reason.
        let root = tempdir().unwrap();
        let workspace = workspace_with(&[(
            "pagoda.html",
            "<html><script type=\"importmap\">\
             {\"imports\":{\"three\":\"./vendor/three.module.js\"}}\
             </script><script type=\"module\">import * as THREE from 'three';</script></html>",
        )]);
        let manifest = capture_cell_artifacts(
            root.path(),
            "run-7",
            "run-7:agent:t",
            Some(workspace.path()),
            &["pagoda.html".to_string()],
            &[],
        )
        .unwrap();
        let refused = manifest
            .skipped
            .iter()
            .find(|entry| entry.path == "pagoda.html")
            .expect("the page's unservable import is recorded");
        assert!(
            refused.reason.contains("vendor/three.module.js"),
            "{}",
            refused.reason
        );
    }

    /// A fixture whose asset tree sorts before the library the page imports must
    /// not spend the cell budget first: the captured page would then import a
    /// file the artifact does not carry, which previews as a blank pane.
    #[test]
    fn a_pages_imports_outrank_fixture_assets_that_sort_first() {
        let root = tempdir().unwrap();
        let workspace = workspace_with(&[
            (
                "page.html",
                "<script type=\"module\">import './vendor/three.js';</script>",
            ),
            ("vendor/three.js", "export const three = 1;"),
            ("avatar/aaa.js", "export const aaa = 1;"),
            ("kit/bbb.js", "export const bbb = 1;"),
        ]);
        let changed = vec!["page.html".to_string()];
        let fixture = vec![
            "avatar/aaa.js".to_string(),
            "vendor/three.js".to_string(),
            "kit/bbb.js".to_string(),
        ];
        // Room for the page and one more file, not two.
        let budget = CaptureBudget {
            bytes: 100,
            ..CaptureBudget::default()
        };
        let manifest = capture_cell_artifacts_with(
            root.path(),
            "run-8",
            "run-8:agent:cutscene",
            Some(workspace.path()),
            &changed,
            &fixture,
            budget,
        )
        .unwrap();
        let paths: Vec<&str> = manifest
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert!(
            paths.contains(&"vendor/three.js"),
            "the page's import must survive the budget: {paths:?}"
        );
        assert!(
            !paths.contains(&"avatar/aaa.js"),
            "a fixture asset that sorts first must not outrank the import: {paths:?}"
        );
        assert!(
            !manifest
                .skipped
                .iter()
                .any(|entry| entry.path == "page.html"),
            "the captured page must not be reported as importing a missing file: {:?}",
            manifest.skipped
        );
    }

    /// A page imports one entry module that imports the rest, and the graph is
    /// captured even when the changed-file list only named the page.
    #[test]
    fn the_import_graph_follows_one_module_to_the_next() {
        let root = tempdir().unwrap();
        let workspace = workspace_with(&[
            (
                "scene.html",
                "<script type=\"module\">import './src/main.js';</script>",
            ),
            (
                "src/main.js",
                "import './choreo.js';\nimport './score.js';\n",
            ),
            ("src/choreo.js", "export const dance = 1;"),
            ("src/score.js", "export const song = 1;"),
        ]);
        let changed = vec!["scene.html".to_string()];
        let manifest = capture_cell_artifacts_with(
            root.path(),
            "run-9",
            "run-9:agent:cutscene",
            Some(workspace.path()),
            &changed,
            &[],
            CaptureBudget::default(),
        )
        .unwrap();
        let paths: Vec<&str> = manifest
            .files
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        for needed in ["scene.html", "src/main.js", "src/choreo.js", "src/score.js"] {
            assert!(
                paths.contains(&needed),
                "{needed} must travel with the page: {paths:?}"
            );
        }
    }

    #[test]
    fn capture_records_a_missing_workspace_instead_of_failing() {
        let root = tempdir().unwrap();
        let manifest =
            capture_cell_artifacts(root.path(), "run-3", "run-3:agent:t", None, &[], &[]).unwrap();
        assert!(!manifest.workspace_present);
        assert!(manifest.files.is_empty());
        assert!(read_cell_manifest(root.path(), "run-3", "run-3:agent:t")
            .unwrap()
            .is_some());
    }

    #[test]
    fn reads_reject_traversal_the_manifest_and_the_manifest_file() {
        let root = tempdir().unwrap();
        let workspace = workspace_with(&[("ok.json", "{}")]);
        capture_cell_artifacts(
            root.path(),
            "run-4",
            "run-4:agent:t",
            Some(workspace.path()),
            &["ok.json".to_string()],
            &[],
        )
        .unwrap();
        for bad in ["../ok.json", "/etc/passwd", "", "manifest.json"] {
            let result = read_cell_artifact(root.path(), "run-4", "run-4:agent:t", bad);
            assert!(result.is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn viewer_document_injects_the_model_and_refuses_non_voxel_json() {
        let model = r##"{"version":1,"size":{"x":2,"y":3,"z":2},"palette":{"wall":"#ffffff"},"blocks":[{"x":0,"y":0,"z":0,"c":"wall"}]}"##;
        let document = voxel_viewer_document(model, "pagoda <five>").expect("viewer doc");
        // The injected model is how the page skips the fixture's sibling fetch.
        assert!(document.contains("window.__VOXEL_MODEL__ = {"));
        assert!(document.contains("\"blocks\""));
        assert!(document.contains("<title>pagoda &lt;five&gt;</title>"));
        // A payload that could close the script tag is escaped.
        let hostile = r#"{"blocks":[{"x":0,"y":0,"z":0,"c":"</script>"}]}"#;
        let escaped = voxel_viewer_document(hostile, "t").expect("viewer doc");
        assert!(!escaped.contains("c\":\"</script>"));
        // Not voxel data → no document, so the caller stores the file as-is.
        assert!(voxel_viewer_document(r#"{"ok":true}"#, "t").is_none());
        assert!(voxel_viewer_document("not json", "t").is_none());
    }

    #[test]
    fn a_cell_with_no_capture_lists_nothing() {
        let root = tempdir().unwrap();
        assert!(read_cell_manifest(root.path(), "run-x", "cell-x")
            .unwrap()
            .is_none());
    }
}
