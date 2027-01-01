//! Session-scoped project Explorer read routes — Phase 4 of the execution UX overhaul.
//!
//! Provides authenticated, session-scoped endpoints for browsing the project tree,
//! reading file contents, and viewing working-tree diffs. All paths are resolved
//! against the session's configured workspace and guarded against traversal,
//! symlink escapes, and absolute-path injection.

use super::{json_error, json_not_found, json_response, TransportState};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::Response,
};
// Raw-bytes route: file bytes as base64 JSON (the canvas raw route's shape —
// the auth token stays in the header, never an element attribute).
use base64::Engine;
use serde::{Deserialize, Serialize};

// Typed response envelopes for single-pass serialization via `json_response`.

#[derive(Debug, Serialize)]
struct ProjectTreeResponse {
    session_id: String,
    path: String,
    entries: Vec<TreeEntry>,
    entry_count: usize,
}

#[derive(Debug, Serialize)]
struct ProjectFileResponse {
    session_id: String,
    path: String,
    language: String,
    size: usize,
    binary: bool,
    truncated: bool,
    content: String,
}

#[derive(Debug, Serialize)]
struct ProjectFileRawResponse {
    session_id: String,
    path: String,
    mime: String,
    size: usize,
    /// The file bytes, standard-alphabet base64 (padded) — the canvas raw
    /// route's shape, so the auth token stays in the header and never enters
    /// an `<img src>` or a query string.
    data_base64: String,
}

#[derive(Debug, Serialize)]
struct ProjectDiffResponse {
    session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<String>,
    files: Vec<DiffFile>,
    file_count: usize,
}

/// Upper bound for text file responses. Files larger than this are returned with
/// `truncated: true` and the first `MAX_TEXT_BYTES` bytes. Binary files are never
/// coerced to text.
const MAX_TEXT_BYTES: usize = 512 * 1024;

/// Max entries for non-Git project roots.
const MAX_TREE_ENTRIES: usize = 5000;

/// Size cap for the raw-bytes route: 8 MiB. Images inherit the ceiling
/// `view_image` puts on a vision read, so every image the model can look at is
/// an image the desktop's viewer can display. Audio shares it because the bytes
/// travel the same way — a whole-file base64 payload — and the desktop proxy
/// caps a response body at 16 MiB, which a base64'd 8 MiB file (~10.7 MiB
/// encoded) fits under. An oversize file of either family is refused with that
/// rationale rather than streamed into a blob.
const MAX_RAW_MEDIA_BYTES: usize = 8 * 1024 * 1024;

/// Query parameters for `GET .../project/tree`.
#[derive(Debug, Default, Deserialize)]
pub(super) struct TreeQuery {
    /// Relative path within the workspace to list. Empty or "/" lists the root.
    #[serde(default)]
    path: Option<String>,
}

/// Query parameters for `GET .../project/file`.
#[derive(Debug, Default, Deserialize)]
pub(super) struct FileQuery {
    /// Relative path within the workspace to read.
    path: String,
}

/// Query parameters for `GET .../project/file/raw`.
#[derive(Debug, Default, Deserialize)]
pub(super) struct RawFileQuery {
    /// Workspace-relative or absolute path of the image to serve.
    path: String,
}

/// Query parameters for `GET .../project/diff`.
#[derive(Debug, Default, Deserialize)]
pub(super) struct DiffQuery {
    /// Relative path within the workspace to get a diff for. When absent, returns
    /// the full working-tree diff.
    #[serde(default)]
    path: Option<String>,
}

/// A single entry in the project tree response.
#[derive(Debug, serde::Serialize)]
struct TreeEntry {
    name: String,
    path: String,
    kind: String, // "file" | "dir"
    /// Git status badge: "modified", "added", "deleted", "renamed", "untracked",
    /// or absent (empty string) when the file is clean.
    #[serde(skip_serializing_if = "String::is_empty")]
    status: String,
}

/// Resolve the workspace for a session, verifying it exists. Returns a path
/// (the resolved absolute workspace) or a Response error.
///
/// The returned path is canonicalized so the containment check in `safe_path`
/// compares a canonical child against a canonical workspace prefix. Without
/// this, `Path::starts_with` (byte/component-prefix matching, not semantic
/// containment) could pass or fail spuriously on a non-canonical workspace.
/// See AUDIT_REPORT.md [P1] safe_path TOCTOU + non-canonicalized prefix.
#[allow(clippy::result_large_err)] // same Err shape as `safe_path` below
pub(super) async fn resolve_workspace(
    state: &TransportState,
    session_id: &str,
) -> Result<std::path::PathBuf, Response> {
    let workspace = state.workspace_for_session(session_id).await;
    if !workspace.is_dir() {
        return Err(json_not_found("Workspace", &workspace.to_string_lossy()));
    }
    // Canonicalize so containment checks are semantic, not byte-prefix. Fall
    // back to the raw path only if canonicalization fails (e.g. a parent
    // component is a dangling symlink, which is_dir already filtered for the
    // leaf, but a deeper ancestor could still be one).
    Ok(workspace.canonicalize().unwrap_or(workspace))
}

/// Canonicalize and verify a path is inside the workspace. Guards against
/// traversal (`..`), paths outside the workspace, and symlink escapes. Returns
/// the canonicalized absolute path if safe, or a 403/404 Response.
///
/// A path is accepted in either form the explorer's clients speak: absolute
/// (a tool row's chip names the file the way the call did, so an agent that
/// read `/…/workspace/src/lib.rs` hands over an absolute path) or relative to
/// the workspace (the tree, the `@` index, and a diff scope). An absolute path
/// resolves at its word only when it lands inside the workspace; otherwise the
/// leading `/` keeps its older meaning of "the workspace root", which is how a
/// client that prefixes a relative path spells it.
///
/// NOTE: there remains a narrow read-only TOCTOU window between
/// `canonicalize()`+`starts_with()` returning and the caller's subsequent file
/// operation — a path component swapped for an out-of-workspace symlink in that
/// gap could redirect a read. Impact is read-only (the explorer routes), and a
/// full `openat`-chain fix is a dedicated effort; the canonicalization +
/// control-char sanitization here closes the higher-likelihood prefix-mismatch
/// and injection vectors. See AUDIT_REPORT.md [P1] safe_path.
#[allow(clippy::result_large_err)]
pub(super) fn safe_path(
    workspace: &std::path::Path,
    subpath: &str,
) -> Result<std::path::PathBuf, Response> {
    let requested = subpath.trim();
    // Reject null bytes and C0/DEL control characters before any resolution:
    // a real path carries none of them, and they confuse downstream tools.
    if requested.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Path contains invalid control characters".to_string(),
        ));
    }
    let requested_path = std::path::Path::new(requested);
    if requested_path.is_absolute() {
        if let Ok(canonical) = requested_path.canonicalize() {
            if canonical.starts_with(workspace) {
                return Ok(canonical);
            }
        }
    }
    let subpath = requested.trim_start_matches('/');
    if subpath.is_empty() || subpath == "." {
        return Ok(workspace.to_path_buf());
    }
    let candidate = workspace.join(subpath);
    // Canonicalize to resolve any symlinks or `..` components.
    let canonical = match candidate.canonicalize() {
        Ok(p) => p,
        Err(_) => {
            // Path doesn't exist or can't be resolved — reject, reporting the
            // path as the client spelled it.
            return Err(json_error(
                StatusCode::NOT_FOUND,
                format!("Path not found in workspace: {requested}"),
            ));
        }
    };
    // Must be within the workspace root. Both sides are canonical (workspace is
    // canonicalized in resolve_workspace), so starts_with is semantic here.
    if !canonical.starts_with(workspace) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "Path traversal outside workspace is not allowed".to_string(),
        ));
    }
    Ok(canonical)
}

/// The workspace-relative spelling of an already-resolved path — the name the
/// tree entries, the `@` index, and the diff scopes all use, so a response can
/// echo the file the way the rest of the explorer names it. `safe_path` only
/// ever yields a path inside the workspace.
fn workspace_relative(workspace: &std::path::Path, resolved: &std::path::Path) -> String {
    resolved
        .strip_prefix(workspace)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
}

/// The name a file response uses: the workspace-relative spelling inside the
/// workspace — the one the tree, the `@` index, and the diff scopes all speak —
/// and the absolute path outside it, where no tree entry exists to name.
fn display_path(workspace: &std::path::Path, resolved: &std::path::Path) -> String {
    let relative = workspace_relative(workspace, resolved);
    if relative.is_empty() {
        resolved.to_string_lossy().to_string()
    } else {
        relative
    }
}

/// Build a map of dirty-file statuses from `git status --porcelain`. With
/// `untracked_files_all`, untracked directories are expanded per-file
/// (`--untracked-files=all`) — the flat file index wants a badge on each
/// mentionable file, while the tree view maps the collapsed `?? dir/` line
/// onto its directory entry.
async fn dirty_status_map(
    workspace: &std::path::Path,
    untracked_files_all: bool,
) -> std::collections::HashMap<String, String> {
    use tokio::process::Command;
    let workspace_str = workspace.to_string_lossy();
    let mut args = vec!["-C", workspace_str.as_ref(), "status", "--porcelain=v1"];
    if untracked_files_all {
        args.push("--untracked-files=all");
    }
    let out = Command::new("git")
        .args(&args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .await;
    let Ok(out) = out else {
        return std::collections::HashMap::new();
    };
    if !out.status.success() {
        return std::collections::HashMap::new();
    }
    let body = String::from_utf8_lossy(&out.stdout);
    let mut map = std::collections::HashMap::new();
    for line in body.lines() {
        if line.len() < 4 {
            continue;
        }
        let status_chars = &line[..2];
        let path_field = &line[3..];
        let path = path_field.rsplit(" -> ").next().unwrap_or(path_field);
        let badge = match status_chars {
            "M " | " M" | "MM" => "modified",
            "A " => "added",
            "D " | " D" => "deleted",
            "R " => "renamed",
            "??" => "untracked",
            _ => continue,
        };
        map.insert(path.to_string(), badge.to_string());
    }
    map
}

/// `GET /api/v1/sessions/:id/project/tree` — list a directory in the project.
///
/// Returns the immediate children (files and directories) of the requested path,
/// with git status badges. Uses `git ls-files` + `git ls-files --others` to
/// build the tree from tracked and non-ignored untracked files, respecting
/// `.gitignore`. Falls back to a bounded filesystem walk when the workspace
/// is not a git repository.
pub(super) async fn get_project_tree(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<TreeQuery>,
) -> Response {
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(w) => w,
        Err(response) => return response,
    };
    let subpath = query.path.as_deref().unwrap_or("");
    let dir = match safe_path(&workspace, subpath) {
        Ok(p) => p,
        Err(response) => return response,
    };
    if !dir.is_dir() {
        return json_error(
            StatusCode::NOT_FOUND,
            format!("'{}' is not a directory", subpath),
        );
    }

    // Try git-based tree first.
    let (entries, git_available) = if workspace.join(".git").exists() {
        match build_git_tree(&workspace, &dir).await {
            Some(entries) => (entries, true),
            None => (Vec::new(), false),
        }
    } else {
        (Vec::new(), false)
    };

    // Fall back to filesystem walk when git isn't available or returns nothing.
    let entries = if entries.is_empty() && !git_available {
        build_fs_tree(&workspace, &dir).await
    } else {
        entries
    };

    json_response(ProjectTreeResponse {
        entry_count: entries.len(),
        entries,
        session_id,
        path: subpath.to_string(),
    })
}

/// Build tree entries for a directory using git's file listing. Returns the
/// entries for the immediate children of `dir` within `workspace`.
async fn build_git_tree(
    workspace: &std::path::Path,
    dir: &std::path::Path,
) -> Option<Vec<TreeEntry>> {
    use tokio::process::Command;

    // Get the relative path of dir within workspace.
    let rel = dir.strip_prefix(workspace).ok()?;
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let prefix = if rel_str.is_empty() || rel_str == "." {
        String::new()
    } else {
        format!("{}/", rel_str)
    };

    // Collect tracked files under this directory. `--` ends option parsing:
    // `prefix` is a directory name taken from the workspace, so a directory
    // literally named `--others` (or `-x`) would otherwise be read by git as a
    // switch instead of a pathspec.
    let ls_args = if prefix.is_empty() {
        vec!["ls-files"]
    } else {
        vec!["ls-files", "--", &prefix]
    };
    let tracked_out = Command::new("git")
        .args(["-C", &workspace.to_string_lossy()])
        .args(&ls_args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .await
        .ok()?;
    if !tracked_out.status.success() {
        return None;
    }
    let tracked = String::from_utf8_lossy(&tracked_out.stdout);

    // Collect untracked non-ignored files. Same `--` rule as above.
    let untracked_args = if prefix.is_empty() {
        vec!["ls-files", "--others", "--exclude-standard"]
    } else {
        vec!["ls-files", "--others", "--exclude-standard", "--", &prefix]
    };
    let untracked_out = Command::new("git")
        .args(["-C", &workspace.to_string_lossy()])
        .args(&untracked_args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .await
        .ok()?;
    let untracked = String::from_utf8_lossy(&untracked_out.stdout);

    // Build dirty status map.
    let dirty_map = dirty_status_map(workspace, false).await;

    // Collect immediate children.
    let mut seen = std::collections::BTreeSet::new();
    let mut entries: Vec<TreeEntry> = Vec::new();

    for line in tracked.lines().chain(untracked.lines()) {
        if line.is_empty() || !line.starts_with(&prefix) {
            continue;
        }
        let remainder = &line[prefix.len()..];
        if remainder.is_empty() {
            continue;
        }
        // First component of the remainder determines whether it's a dir or file.
        let child = if let Some(slash) = remainder.find('/') {
            // Directory — take the first component.
            let name = &remainder[..slash];
            let full_rel = format!("{}{name}", prefix);
            if !seen.insert(full_rel.clone()) {
                continue;
            }
            TreeEntry {
                name: name.to_string(),
                path: full_rel.clone(),
                kind: "dir".to_string(),
                status: String::new(),
            }
        } else {
            let full_rel = format!("{}{remainder}", prefix);
            if !seen.insert(full_rel.clone()) {
                continue;
            }
            let status = dirty_map.get(&full_rel).cloned().unwrap_or_default();
            TreeEntry {
                name: remainder.to_string(),
                path: full_rel.clone(),
                kind: "file".to_string(),
                status,
            }
        };
        entries.push(child);
    }

    Some(entries)
}

/// Build tree entries using a bounded filesystem walk. Used when the workspace
/// is not a git repository.
async fn build_fs_tree(workspace: &std::path::Path, dir: &std::path::Path) -> Vec<TreeEntry> {
    let mut entries = Vec::new();
    let mut read_dir = match tokio::fs::read_dir(dir).await {
        Ok(rd) => rd,
        Err(_) => return entries,
    };

    while let Ok(Some(entry)) = read_dir.next_entry().await {
        if entries.len() >= MAX_TREE_ENTRIES {
            break;
        }
        let name = match entry.file_name().to_str() {
            Some(n) => n.to_string(),
            None => continue,
        };
        // Skip hidden files and common ignore patterns.
        if name.starts_with('.') || name == "node_modules" || name == "target" {
            continue;
        }
        let path = match entry.path().strip_prefix(workspace) {
            Ok(p) => p.to_string_lossy().replace('\\', "/"),
            Err(_) => continue,
        };
        let kind = if entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) {
            "dir"
        } else {
            "file"
        };
        entries.push(TreeEntry {
            name,
            path,
            kind: kind.to_string(),
            status: String::new(),
        });
    }

    entries.sort_by(|a, b| {
        // Directories first, then by name.
        if a.kind != b.kind {
            if a.kind == "dir" {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            }
        } else {
            a.name.cmp(&b.name)
        }
    });
    entries
}

/// Typed response for `GET .../project/files` — the flat, bounded file index
/// behind the composer's `@`-mention picker (the tree route lists one
/// directory per call, which cannot back a fuzzy search over the workspace).
#[derive(Debug, Serialize)]
struct ProjectFilesResponse {
    session_id: String,
    entries: Vec<FileIndexEntry>,
    entry_count: usize,
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct FileIndexEntry {
    name: String,
    path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    status: String,
}

/// Upper bound for the flat file index. Beyond this the picker still works,
/// but only the shallowest entries survive — an operator reaching the cap
/// should scope the session to a tighter workspace.
const MAX_FILE_INDEX_ENTRIES: usize = 4_000;

/// Depth bound for the non-git filesystem walk backing the file index.
const MAX_FILE_INDEX_DEPTH: usize = 12;

/// `GET /api/v1/sessions/:id/project/files` — flat workspace file index for
/// the `@`-mention picker. Files only, workspace-relative paths, git-aware
/// (`.gitignore` respected, status badges included) with a bounded filesystem
/// walk fallback for non-git directories. Sorted shallow-first so the entries
/// most likely to be mentioned survive the cap.
pub(super) async fn get_project_files(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
) -> Response {
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(w) => w,
        Err(response) => return response,
    };

    let (mut entries, git_available) = if workspace.join(".git").exists() {
        match build_git_file_index(&workspace).await {
            Some(entries) => (entries, true),
            None => (Vec::new(), false),
        }
    } else {
        (Vec::new(), false)
    };
    if entries.is_empty() && !git_available {
        entries = build_fs_file_index(&workspace, &workspace).await;
    }

    let (entries, truncated) = finalize_file_index(entries);
    json_response(ProjectFilesResponse {
        session_id,
        entry_count: entries.len(),
        entries,
        truncated,
    })
}

/// Sort the index shallow-first and apply the cap. Returns the final entries
/// plus whether the cap discarded anything (the picker surfaces this).
fn finalize_file_index(mut entries: Vec<FileIndexEntry>) -> (Vec<FileIndexEntry>, bool) {
    sort_file_index(&mut entries);
    let truncated = entries.len() > MAX_FILE_INDEX_ENTRIES;
    if truncated {
        entries.truncate(MAX_FILE_INDEX_ENTRIES);
    }
    (entries, truncated)
}

/// Rank mention candidates shallow-first (fewer path segments first, then
/// lexicographic) — the signal a picker wants when the index must be cut.
fn sort_file_index(entries: &mut [FileIndexEntry]) {
    let depth = |entry: &FileIndexEntry| entry.path.matches('/').count();
    entries.sort_by(|a, b| depth(a).cmp(&depth(b)).then_with(|| a.path.cmp(&b.path)));
}

/// Run `git <args>` in `workspace` and return stdout on success.
async fn git_output(workspace: &std::path::Path, args: &[&str]) -> Option<String> {
    use tokio::process::Command;
    let out = Command::new("git")
        .args(["-C", &workspace.to_string_lossy()])
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .output()
        .await
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Build the flat file index from git's listings (tracked + non-ignored
/// untracked). `git ls-files` emits files only, so no directory filtering is
/// needed. `None` when git fails (the caller falls back to a plain walk).
async fn build_git_file_index(workspace: &std::path::Path) -> Option<Vec<FileIndexEntry>> {
    let tracked = git_output(workspace, &["ls-files"]).await?;
    let untracked = git_output(workspace, &["ls-files", "--others", "--exclude-standard"]).await?;
    let dirty_map = dirty_status_map(workspace, true).await;

    let mut seen = std::collections::BTreeSet::new();
    let mut entries = Vec::new();
    for line in tracked.lines().chain(untracked.lines()) {
        if line.is_empty() || !seen.insert(line.to_string()) {
            continue;
        }
        let Some(name) = line.rsplit('/').next() else {
            continue;
        };
        entries.push(FileIndexEntry {
            name: name.to_string(),
            path: line.to_string(),
            status: dirty_map.get(line).cloned().unwrap_or_default(),
        });
    }
    Some(entries)
}

/// Bounded walk for non-git workspaces. Skips hidden entries,
/// `node_modules`/`target`, and symlinks (never follows a linked directory
/// out of the workspace or into a cycle). Iterative with an explicit stack —
/// collection order is irrelevant because the index is sorted afterwards.
/// Stops one entry PAST `MAX_FILE_INDEX_ENTRIES` (the sentinel that lets
/// `finalize_file_index` distinguish "at the cap" from "capped").
async fn build_fs_file_index(
    workspace: &std::path::Path,
    dir: &std::path::Path,
) -> Vec<FileIndexEntry> {
    let mut files = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > MAX_FILE_INDEX_DEPTH || files.len() > MAX_FILE_INDEX_ENTRIES {
            continue;
        }
        let Ok(mut read_dir) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = read_dir.next_entry().await {
            if files.len() > MAX_FILE_INDEX_ENTRIES {
                break;
            }
            let name = match entry.file_name().to_str() {
                Some(n) => n.to_string(),
                None => continue,
            };
            if name.starts_with('.') || name == "node_modules" || name == "target" {
                continue;
            }
            let file_type = match entry.file_type().await {
                Ok(t) => t,
                Err(_) => continue,
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = match entry.path().strip_prefix(workspace) {
                Ok(p) => p.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            if file_type.is_dir() {
                stack.push((entry.path(), depth + 1));
            } else {
                files.push(FileIndexEntry {
                    name,
                    path,
                    status: String::new(),
                });
            }
        }
    }
    files
}

/// `GET /api/v1/sessions/:id/project/file` — a workspace file's text content
/// (and the file content as a string). Binary files return `binary: true` with
/// no content. Text files larger than 512 KiB are truncated with
/// `truncated: true`.
///
/// Resolution follows the file tools' READ policy, not the tree's write jail:
/// reads are free anywhere on disk, workspace-relative or absolute, with masked
/// operator state the one closed boundary ([`read_path_free`]). A file an agent
/// wrote outside the session workspace — a scratch tree, a benchmark artifact —
/// is exactly the file an operator clicks in the transcript, so the viewer must
/// open it.
pub(super) async fn get_project_file(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<FileQuery>,
) -> Response {
    let requested_path = query.path.trim();
    if requested_path.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "File path is required".to_string());
    }
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(w) => w,
        Err(response) => return response,
    };
    let abs_path = match read_path_free(&workspace, requested_path) {
        Ok(p) => p,
        Err(response) => return response,
    };
    // The response names the file the way the tree and the viewer title do, so
    // an absolute path from a tool chip answers with the workspace-relative one
    // and the panel's own selection state keeps matching its tree entry.
    let file_path_owned = display_path(&workspace, &abs_path);
    let file_path = file_path_owned.as_str();

    // Detect binary by checking for null bytes in the first 8 KiB.
    let mut first_chunk = vec![0u8; 8192];
    let mut file = match tokio::fs::File::open(&abs_path).await {
        Ok(f) => f,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    use tokio::io::AsyncReadExt;
    let n = file.read(&mut first_chunk).await.unwrap_or(0);
    let is_binary = first_chunk[..n].contains(&0u8);

    // Read the full file, but cap at MAX_TEXT_BYTES.
    let metadata = match tokio::fs::metadata(&abs_path).await {
        Ok(m) => m,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let file_size = metadata.len() as usize;

    let (content, truncated) = if is_binary {
        (String::new(), false)
    } else if file_size > MAX_TEXT_BYTES {
        let mut buf = vec![0u8; MAX_TEXT_BYTES];
        // Re-read from the start — we already consumed the first 8 KiB.
        let mut file = match tokio::fs::File::open(&abs_path).await {
            Ok(f) => f,
            Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        let n = file.read(&mut buf).await.unwrap_or(0);
        buf.truncate(n);
        (String::from_utf8_lossy(&buf).to_string(), true)
    } else {
        let buf = match tokio::fs::read(&abs_path).await {
            Ok(b) => b,
            Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        (String::from_utf8_lossy(&buf).to_string(), false)
    };

    let language = detect_language(file_path);

    json_response(ProjectFileResponse {
        session_id,
        path: file_path.to_string(),
        language,
        size: file_size,
        binary: is_binary,
        truncated,
        content,
    })
}

/// Resolve a path for the raw-bytes route under the file tools' READ policy:
/// free anywhere on disk, workspace-relative or absolute, with the masked
/// operator-state set as the one closed boundary (`shared::workspace::…` owns
/// the rule so this cannot drift from `read`/`view_image`). A leading `/` is
/// an absolute path here — unlike [`safe_path`], which strips it and re-roots
/// the path inside the workspace.
///
/// Rejections: 400 for control characters or a `..` component, 403 for masked
/// state, 404 for a miss.
#[allow(clippy::result_large_err)] // same Err shape as `safe_path` above
pub(super) fn read_path_free(
    workspace: &std::path::Path,
    raw_path: &str,
) -> Result<std::path::PathBuf, Response> {
    // The candidate set goes through the workspace carve-out first: a
    // workspace that lives inside the operator state dir (a dev instance whose
    // OXAGENT_CONFIG_DIR holds it) must stay readable to its own agent.
    let masks =
        shared::workspace::workspace_state_masks(config::masked_state_dir_candidates(), workspace);
    read_path_free_with_masks(workspace, raw_path, &masks)
}

/// [`read_path_free`] with the mask set supplied by the caller — the seam
/// tests use to pin the masked-read boundary without depending on the host's
/// real config/home state.
#[allow(clippy::result_large_err)]
fn read_path_free_with_masks(
    workspace: &std::path::Path,
    raw_path: &str,
    masks: &[std::path::PathBuf],
) -> Result<std::path::PathBuf, Response> {
    // Null bytes and C0/DEL control characters are rejected before the join:
    // they are never legitimate in a path and can confuse downstream tools.
    if raw_path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Path contains invalid control characters".to_string(),
        ));
    }
    let requested = std::path::Path::new(raw_path);
    if requested
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Path cannot contain '..' — potential directory traversal".to_string(),
        ));
    }
    let candidate = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        workspace.join(requested)
    };
    if let Some(message) =
        shared::workspace::masked_state_denial(masks, &candidate, requested, "readable")
    {
        return Err(json_error(StatusCode::FORBIDDEN, message));
    }
    match candidate.canonicalize() {
        Ok(canonical) if canonical.is_file() => Ok(canonical),
        _ => Err(path_miss_response(workspace, &candidate, raw_path)),
    }
}

/// The 404 for a path that does not resolve to a file. Inside the workspace
/// this keeps the explorer's miss dialect ([`safe_path`]'s line, so a client's
/// existing "not found" handling reads the same message); outside, an ordinary
/// miss — free reads have no boundary to report there.
fn path_miss_response(
    workspace: &std::path::Path,
    candidate: &std::path::Path,
    raw_path: &str,
) -> Response {
    let inside_workspace = shared::workspace::canonical_nearest_ancestor(candidate)
        .is_some_and(|ancestor| ancestor.starts_with(workspace));
    if inside_workspace {
        json_error(
            StatusCode::NOT_FOUND,
            format!("Path not found in workspace: {raw_path}"),
        )
    } else {
        json_error(StatusCode::NOT_FOUND, format!("Path not found: {raw_path}"))
    }
}

/// `GET /api/v1/sessions/:id/project/file/raw` — file bytes as JSON base64.
///
/// The binary sibling of `.../project/file`: `.../file` serves text (and
/// reports `binary: true` with no content for anything else), so a media file
/// the agent viewed or the Files panel listed had no way to reach a viewer.
/// The response carries `{session_id, path, mime, size, data_base64}` — the
/// canvas raw route's shape — so clients build a blob URL and the auth token
/// stays in the header. Media types only (the shared `media_mime_for_extension`
/// map — the `view_image` image set plus audio): 415 for anything else, 413
/// above [`MAX_RAW_MEDIA_BYTES`].
pub(super) async fn get_project_file_raw(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<RawFileQuery>,
) -> Response {
    let raw_path = query.path.trim();
    if raw_path.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "File path is required".to_string());
    }
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(w) => w,
        Err(response) => return response,
    };
    let resolved = match read_path_free(&workspace, raw_path) {
        Ok(path) => path,
        Err(response) => return response,
    };

    let extension = resolved
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let Some(mime) = shared::workspace::media_mime_for_extension(&extension) else {
        return json_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            format!(
                "'{raw_path}' is not a supported media type — images: png, jpg/jpeg, gif, webp; \
                 audio: mp3, wav, m4a, aac, flac, ogg, opus, weba."
            ),
        );
    };

    let size = match tokio::fs::metadata(&resolved).await {
        Ok(metadata) => metadata.len() as usize,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if size > MAX_RAW_MEDIA_BYTES {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!(
                "'{raw_path}' is {size} bytes; the cap is {MAX_RAW_MEDIA_BYTES} bytes ({} MiB).",
                MAX_RAW_MEDIA_BYTES / 1024 / 1024
            ),
        );
    }

    let bytes = match tokio::fs::read(&resolved).await {
        Ok(bytes) => bytes,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    json_response(ProjectFileRawResponse {
        session_id,
        path: raw_path.to_string(),
        mime: mime.to_string(),
        size,
        data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

/// Upper bound on one untracked file's content folded into the diff. Anything
/// bigger renders as a binary entry — the panel shows that it exists without
/// dumping megabytes of uncolorable text into the view.
const MAX_UNTRACKED_DIFF_BYTES: usize = 1024 * 1024;

/// The diff text the project-diff route serves: every tracked change — staged
/// and unstaged alike — against HEAD, plus untracked files appended as
/// added-file sections.
///
/// Plain `git diff` reads tree-vs-index, which misses what a review surface is
/// asked about: a staged edit is invisible, a file git does not track yet
/// prints nothing, and a run that committed its work left the panel at "no
/// changes" right after the very edits under inspection. HEAD is the honest
/// base — everything the tree carries that HEAD does not.
async fn project_diff_text(
    workspace: &std::path::Path,
    path: Option<&str>,
) -> shared::Result<String> {
    let workspace_str = workspace.to_string_lossy().to_string();
    // Literal pathspecs: a scoped read of an existing file must show its diff
    // even when the name carries glob metacharacters. It is a global option —
    // it belongs before the subcommand, where the diff builtin would reject it.
    let mut args: Vec<&str> = vec![
        "-C",
        &workspace_str,
        "--literal-pathspecs",
        "diff",
        "HEAD",
        "--no-color",
    ];
    if let Some(path) = path {
        args.push("--");
        args.push(path);
    }
    let out = tokio::process::Command::new("git")
        .args(&args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .await
        .map_err(|e| shared::Error::Io(e.to_string()))?;
    let mut diff_text = if out.status.success() {
        String::from_utf8_lossy(&out.stdout).to_string()
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        // A repo with no commits has no HEAD to name — tree-vs-index is the
        // whole story there, so fall back to the plain form.
        let unborn = stderr.contains("bad revision") || stderr.contains("unknown revision");
        if !unborn {
            return Err(shared::Error::Gateway(stderr));
        }
        let mut plain: Vec<&str> = vec!["-C", &workspace_str, "diff", "--no-color"];
        if let Some(path) = path {
            plain.push("--");
            plain.push(path);
        }
        let plain_out = tokio::process::Command::new("git")
            .args(&plain)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .output()
            .await
            .map_err(|e| shared::Error::Io(e.to_string()))?;
        if !plain_out.status.success() {
            return Err(shared::Error::Gateway(
                String::from_utf8_lossy(&plain_out.stderr)
                    .trim()
                    .to_string(),
            ));
        }
        String::from_utf8_lossy(&plain_out.stdout).to_string()
    };

    for section in untracked_diff_sections(workspace, path).await? {
        diff_text.push_str(&section);
    }
    Ok(diff_text)
}

/// Added-file diff sections for every untracked file the scope covers, in
/// `git ls-files` order.
///
/// No tree diff shows an untracked file — `git diff HEAD` prints nothing for a
/// path git does not track — so the explorer synthesizes their sections. The
/// `/dev/null` headers keep them byte-compatible with what git itself emits
/// for a staged new file, and `parse_diff` reads both the same way.
async fn untracked_diff_sections(
    workspace: &std::path::Path,
    path: Option<&str>,
) -> shared::Result<Vec<String>> {
    let workspace_str = workspace.to_string_lossy().to_string();
    let out = tokio::process::Command::new("git")
        .args([
            "-C",
            &workspace_str,
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .await
        .map_err(|e| shared::Error::Io(e.to_string()))?;
    if !out.status.success() {
        return Err(shared::Error::Gateway(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let mut sections = Vec::new();
    for rel in String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter(|entry| !entry.is_empty())
    {
        // Scoped read: the file itself, or anything beneath it when the scope
        // names a directory.
        if let Some(scope) = path {
            let scope = scope.trim_end_matches('/');
            if rel != scope && !rel.starts_with(&format!("{scope}/")) {
                continue;
            }
        }
        let bytes = match tokio::fs::read(workspace.join(rel)).await {
            Ok(bytes) => bytes,
            // Raced away between listing and reading — an enumerated file that
            // vanished in between is nothing to show, not a failure.
            Err(_) => continue,
        };
        sections.push(untracked_diff_section(rel, &bytes));
    }
    Ok(sections)
}

/// Directories a whole-workspace walk never descends into: VCS internals,
/// agent state, and the dependency/build trees whose contents are never what
/// a review is about.
const WORKSPACE_WALK_SKIPPED_DIRS: &[&str] = &[
    ".git",
    ".oxagent",
    ".oxmark",
    ".venv",
    "venv",
    "node_modules",
    "target",
    "dist",
    "build",
    "__pycache__",
    ".next",
    ".cache",
];

/// The walk's two ceilings: a scratch workspace holding thousands of small
/// files, or a handful of multi-megabyte ones, must both stay a bounded
/// answer — a review fetch is not a workspace archive.
const MAX_WORKSPACE_DIFF_FILES: usize = 400;
const MAX_WORKSPACE_DIFF_BYTES: usize = 8 * 1024 * 1024;

/// Workspace-relative file paths for a non-git workspace, scope-filtered,
/// capped at [`MAX_WORKSPACE_DIFF_FILES`]. Iterative (explicit stack) and
/// symlink-blind on purpose: `file_type()` does not follow, so a link is
/// neither read nor descended — no loop, no out-of-workspace content.
async fn collect_workspace_files(
    workspace: &std::path::Path,
    scope: Option<&str>,
    out: &mut Vec<String>,
) -> shared::Result<()> {
    let scope = scope.map(|s| s.replace('\\', "/").trim_end_matches('/').to_string());
    let mut stack = vec![workspace.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut entries = tokio::fs::read_dir(&dir)
            .await
            .map_err(|e| shared::Error::Io(e.to_string()))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|e| shared::Error::Io(e.to_string()))?
        {
            let file_type = match entry.file_type().await {
                Ok(ft) => ft,
                // Raced away between listing and stat — nothing to show.
                Err(_) => continue,
            };
            let rel = match entry.path().strip_prefix(workspace) {
                Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            if file_type.is_dir() {
                let name = entry.file_name();
                if !WORKSPACE_WALK_SKIPPED_DIRS.contains(&name.to_string_lossy().as_ref()) {
                    stack.push(entry.path());
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            if let Some(scope) = &scope {
                if rel != *scope && !rel.starts_with(&format!("{scope}/")) {
                    continue;
                }
            }
            out.push(rel);
            if out.len() >= MAX_WORKSPACE_DIFF_FILES {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// The diff text for a workspace with no `.git`: every file is new, so the
/// whole tree (scope-filtered) is served as synthesized added-file sections —
/// the same shape the untracked path emits inside a repo. This is what the
/// app's own per-thread workspaces are, and they deserve a working Review tab
/// rather than a 404.
async fn non_git_diff_text(
    workspace: &std::path::Path,
    path: Option<&str>,
) -> shared::Result<String> {
    let mut rels = Vec::new();
    collect_workspace_files(workspace, path, &mut rels).await?;
    rels.sort();
    let mut out = String::new();
    for rel in rels {
        if out.len() >= MAX_WORKSPACE_DIFF_BYTES {
            break;
        }
        let bytes = match tokio::fs::read(workspace.join(&rel)).await {
            Ok(bytes) => bytes,
            // Raced away between walking and reading — nothing to show.
            Err(_) => continue,
        };
        out.push_str(&untracked_diff_section(&rel, &bytes));
    }
    Ok(out)
}

/// One untracked file as a git-shaped added-file diff. Content carrying a NUL
/// byte or over [`MAX_UNTRACKED_DIFF_BYTES`] renders as a binary entry.
fn untracked_diff_section(rel_path: &str, bytes: &[u8]) -> String {
    let header = format!("diff --git a/{rel_path} b/{rel_path}\nnew file mode 100644\n");
    if bytes.len() > MAX_UNTRACKED_DIFF_BYTES || bytes.contains(&0) {
        return format!("{header}Binary files a/{rel_path} and b/{rel_path} differ\n");
    }
    let text = String::from_utf8_lossy(bytes);
    // `split('\n')` hands a trailing newline its own empty last entry — that
    // phantom is not a line.
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last().is_some_and(|last| last.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        // An empty new file: headers only, the shape git emits.
        return header;
    }
    let mut section = format!(
        "{header}--- /dev/null\n+++ b/{rel_path}\n@@ -0,0 +1,{} @@\n",
        lines.len()
    );
    for line in lines {
        section.push('+');
        section.push_str(line);
        section.push('\n');
    }
    section
}

/// `GET /api/v1/sessions/:id/project/diff` — get a structured working-tree diff.
///
/// Returns the diff for a specific file (when `path` is specified) or the full
/// working-tree diff. In a git repo the basis is HEAD: tracked changes staged
/// and unstaged, plus untracked files as additions. In a workspace with no
/// `.git` (the app's own per-thread scratch dirs) every file is new, so the
/// tree is served as synthesized added-file sections. The diff is structured
/// as files/hunks/lines with old/new line numbers and line kind
/// (add/delete/context).
pub(super) async fn get_project_diff(
    State(state): State<TransportState>,
    Path(session_id): Path<String>,
    Query(query): Query<DiffQuery>,
) -> Response {
    let workspace = match resolve_workspace(&state, &session_id).await {
        Ok(w) => w,
        Err(response) => return response,
    };

    // A scope arrives absolute from a tool chip or workspace-relative from the
    // tree; git pathspecs are workspace-relative, so both resolve through
    // `safe_path` and are named back in that form.
    let raw_scope = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty());
    let scoped: Option<String> = match raw_scope {
        Some(path) => {
            // Validate path safety before any git invocation.
            let resolved = match safe_path(&workspace, path) {
                Ok(resolved) => resolved,
                Err(response) => return response,
            };
            let relative = workspace_relative(&workspace, &resolved);
            // The workspace root itself is no scope at all.
            (!relative.is_empty()).then_some(relative)
        }
        None => None,
    };

    let diff = if workspace.join(".git").exists() {
        project_diff_text(&workspace, scoped.as_deref()).await
    } else {
        non_git_diff_text(&workspace, scoped.as_deref()).await
    };
    let diff_text = match diff {
        Ok(text) => text,
        Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if diff_text.trim().is_empty() {
        return json_response(ProjectDiffResponse {
            session_id,
            diff: None,
            files: Vec::new(),
            file_count: 0,
        });
    }

    let files = parse_diff(&diff_text);
    let file_count = files.len();

    json_response(ProjectDiffResponse {
        session_id,
        diff: Some(diff_text),
        files,
        file_count,
    })
}

/// A parsed diff file.
#[derive(Debug, serde::Serialize)]
struct DiffFile {
    old_path: String,
    new_path: String,
    kind: String, // "modified", "added", "deleted", "renamed", "binary"
    hunks: Vec<DiffHunk>,
}

/// A hunk within a diff file.
#[derive(Debug, serde::Serialize)]
struct DiffHunk {
    header: String,
    old_start: usize,
    old_lines: usize,
    new_start: usize,
    new_lines: usize,
    lines: Vec<DiffLine>,
}

/// A single line within a diff hunk.
#[derive(Debug, serde::Serialize)]
struct DiffLine {
    kind: String, // "add", "delete", "context"
    old_line_no: Option<usize>,
    new_line_no: Option<usize>,
    content: String,
}

/// Parse unified diff text into structured file/hunk/line data.
fn parse_diff(diff_text: &str) -> Vec<DiffFile> {
    let mut files = Vec::new();
    let mut current_file: Option<DiffFile> = None;
    let mut current_hunk: Option<DiffHunk> = None;

    for line in diff_text.lines() {
        if line.starts_with("diff --git ") {
            // Finalize previous hunk/file.
            if let Some(hunk) = current_hunk.take() {
                if let Some(ref mut file) = current_file {
                    file.hunks.push(hunk);
                }
            }
            if let Some(file) = current_file.take() {
                files.push(file);
            }
            // Parse old/new paths from "diff --git a/old b/new".
            let rest = line.strip_prefix("diff --git ").unwrap_or("");
            let parts: Vec<&str> = rest.split(' ').collect();
            let old_path = parts
                .first()
                .and_then(|s| s.strip_prefix("a/"))
                .unwrap_or("")
                .to_string();
            let new_path = parts
                .get(1)
                .and_then(|s| s.strip_prefix("b/"))
                .unwrap_or("")
                .to_string();
            current_file = Some(DiffFile {
                old_path,
                new_path,
                kind: "modified".to_string(),
                hunks: Vec::new(),
            });
        } else if line.starts_with("--- ") {
            // File kind detection.
            if line.starts_with("--- /dev/null") {
                if let Some(ref mut file) = current_file {
                    file.kind = "added".to_string();
                }
            }
        } else if line.starts_with("+++ ") {
            if line.starts_with("+++ /dev/null") {
                if let Some(ref mut file) = current_file {
                    file.kind = "deleted".to_string();
                }
            }
        } else if line.starts_with("Binary files ") {
            if let Some(ref mut file) = current_file {
                file.kind = "binary".to_string();
                file.hunks.clear(); // no hunks for binary
                current_hunk = None;
            }
        } else if line.starts_with("@@ ") {
            // Finalize previous hunk.
            if let Some(hunk) = current_hunk.take() {
                if let Some(ref mut file) = current_file {
                    file.hunks.push(hunk);
                }
            }
            // Parse "@@ -old_start,old_lines +new_start,new_lines @@"
            let rest = line.strip_prefix("@@ ").unwrap_or("");
            let at_end = rest.rfind(" @@").unwrap_or(rest.len());
            let ranges = &rest[..at_end];
            let parts: Vec<&str> = ranges.split(' ').collect();
            let old_range = parts
                .first()
                .and_then(|s| s.strip_prefix('-'))
                .unwrap_or("-0,0");
            let new_range = parts
                .get(1)
                .and_then(|s| s.strip_prefix('+'))
                .unwrap_or("+0,0");

            let parse_range = |r: &str| -> (usize, usize) {
                let parts: Vec<&str> = r.split(',').collect();
                let start = parts.first().and_then(|s| s.parse().ok()).unwrap_or(0);
                let count = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
                (start, count)
            };
            let (old_start, old_lines) = parse_range(old_range);
            let (new_start, new_lines) = parse_range(new_range);

            current_hunk = Some(DiffHunk {
                header: line.to_string(),
                old_start,
                old_lines,
                new_start,
                new_lines,
                lines: Vec::new(),
            });
        } else if line.starts_with('+') && !line.starts_with("+++ ") {
            // Addition line. The hunk's `+new_start` IS the first line's
            // number, so the offset within the hunk is what the running count
            // already is — adding one gave every gutter number in the diff a
            // line it did not have.
            if let Some(ref mut hunk) = current_hunk {
                let old_line_no = None;
                let new_line_no = hunk.new_start
                    + hunk
                        .lines
                        .iter()
                        .filter(|l| matches!(l.kind.as_str(), "add" | "context"))
                        .count();
                hunk.lines.push(DiffLine {
                    kind: "add".to_string(),
                    old_line_no,
                    new_line_no: Some(new_line_no),
                    content: line.strip_prefix('+').unwrap_or("").to_string(),
                });
            }
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            // Deletion line.
            if let Some(ref mut hunk) = current_hunk {
                let old_line_no = hunk.old_start
                    + hunk
                        .lines
                        .iter()
                        .filter(|l| matches!(l.kind.as_str(), "delete" | "context"))
                        .count();
                let new_line_no = None;
                hunk.lines.push(DiffLine {
                    kind: "delete".to_string(),
                    old_line_no: Some(old_line_no),
                    new_line_no,
                    content: line.strip_prefix('-').unwrap_or("").to_string(),
                });
            }
        } else if line.starts_with(' ') {
            // Context line — numbered on both sides, each from its own start.
            if let Some(ref mut hunk) = current_hunk {
                let old_line_no = hunk.old_start
                    + hunk
                        .lines
                        .iter()
                        .filter(|l| matches!(l.kind.as_str(), "delete" | "context"))
                        .count();
                let new_line_no = hunk.new_start
                    + hunk
                        .lines
                        .iter()
                        .filter(|l| matches!(l.kind.as_str(), "add" | "context"))
                        .count();
                hunk.lines.push(DiffLine {
                    kind: "context".to_string(),
                    old_line_no: Some(old_line_no),
                    new_line_no: Some(new_line_no),
                    content: line.strip_prefix(' ').unwrap_or("").to_string(),
                });
            }
        }
        // Lines starting with "\ " (e.g. "\ No newline at end of file") are ignored.
    }

    // Finalize last hunk/file.
    if let Some(hunk) = current_hunk.take() {
        if let Some(ref mut file) = current_file {
            file.hunks.push(hunk);
        }
    }
    if let Some(file) = current_file.take() {
        files.push(file);
    }

    files
}

/// Detect a highlighting language from a file path.
///
/// The name has the first say: extensionless conventions (`Makefile`,
/// `Dockerfile`) and dotted names whose suffix says nothing (`Dockerfile.dev`,
/// `.editorconfig`) can only be read from the file name itself. Otherwise the
/// extension decides.
///
/// Every answer here must resolve to a grammar the frontend actually ships
/// (`markdown.js`'s registry, guarded by
/// `src/test/highlight-language-coverage.test.js`) — an identifier the viewer
/// cannot resolve renders as escaped plain text, so a name that promises color
/// and cannot deliver is a claim without a treasury. `text` is the honest
/// fallback for everything else.
fn detect_language(path: &str) -> String {
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_lowercase();
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();
    match name.as_str() {
        "makefile" | "gnumakefile" | "bsdmakefile" => return "makefile".to_string(),
        ".editorconfig" => return "ini".to_string(),
        _ => {}
    }
    if name == "dockerfile" || name.starts_with("dockerfile.") || name.ends_with(".dockerfile") {
        return "dockerfile".to_string();
    }
    match ext.as_str() {
        "rs" => "rust",
        "py" => "python",
        "js" | "mjs" | "cjs" => "javascript",
        "ts" | "tsx" => "typescript",
        "jsx" => "javascriptreact",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "md" | "mdx" => "markdown",
        "html" => "html",
        "css" | "scss" | "sass" | "less" => "css",
        "sh" | "bash" | "zsh" => "shell",
        "sql" => "sql",
        "go" => "go",
        "java" => "java",
        "rb" => "ruby",
        "php" => "php",
        "c" | "h" => "c",
        "cpp" | "cxx" | "hpp" | "hxx" | "cc" | "hh" => "cpp",
        "swift" => "swift",
        "kt" | "kts" => "kotlin",
        "rlib" => "rust",
        "vue" => "vue",
        "svelte" => "svelte",
        "astro" => "astro",
        "tex" => "latex",
        "r" => "r",
        "lua" => "lua",
        "pl" | "pm" => "perl",
        "ex" | "exs" => "elixir",
        "erl" => "erlang",
        "hs" => "haskell",
        "clj" | "cljs" | "cljc" | "edn" => "clojure",
        "scala" => "scala",
        "dart" => "dart",
        "zig" => "zig",
        // Markup: the xml grammar carries the element/attribute/tag classes the
        // Files viewer colors (html/vue/svelte/astro ride it through the
        // frontend alias map too).
        "xml" | "xsd" | "xsl" | "xslt" | "xhtml" | "svg" | "rss" | "atom" | "plist" => "xml",
        // Config: key/value files, the ini grammar's shape. TOML is close
        // enough to share it (highlight.js ships no toml grammar).
        "ini" | "cfg" | "conf" | "properties" | "editorconfig" => "ini",
        "mk" => "makefile",
        "dockerfile" => "dockerfile",
        "diff" | "patch" => "diff",
        // Interface and schema languages: the curated registry now
        // ships their grammars. `.m` is Objective-C by this product's domain —
        // MATLAB is the other claimant for that suffix and ships no module.
        "proto" => "protobuf",
        "graphql" | "gql" => "graphql",
        "m" | "mm" => "objectivec",
        "jl" => "julia",
        "nim" | "nims" => "nim",
        _ => "text",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_diff_handles_single_file() {
        let diff = "diff --git a/src/lib.rs b/src/lib.rs
index abc..def 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,4 @@
 fn hello() {
     println!(\"hello\");
+    println!(\"world\");
 }
";
        let files = parse_diff(diff);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].old_path, "src/lib.rs");
        assert_eq!(files[0].new_path, "src/lib.rs");
        assert_eq!(files[0].hunks.len(), 1);
        assert_eq!(files[0].hunks[0].lines.len(), 4);
        assert_eq!(files[0].hunks[0].lines[0].kind, "context");
        assert_eq!(files[0].hunks[0].lines[2].kind, "add");
        assert_eq!(
            files[0].hunks[0].lines[2].content,
            "    println!(\"world\");"
        );
    }

    #[test]
    fn parse_diff_numbers_lines_from_the_hunk_start() {
        // A hunk's `-1,5` / `+1,5` start IS the first displayed line's number
        // on that side, so the gutters must read like the file: `alpha` is
        // line 1. Every number rendered from a parsed diff ran a line late
        // while these offsets carried a +1.
        let diff = "diff --git a/f.txt b/f.txt
--- a/f.txt
+++ b/f.txt
@@ -1,5 +1,5 @@
 alpha
-beta
+BETA
 gamma
 delta
 epsilon
";
        let files = parse_diff(diff);
        let lines = &files[0].hunks[0].lines;
        assert_eq!(lines[0].old_line_no, Some(1));
        assert_eq!(lines[0].new_line_no, Some(1));
        // The delete keeps the old-side number its context left off at; the
        // add takes the new-side one. Both are line 2 of their own file.
        assert_eq!(lines[1].old_line_no, Some(2));
        assert_eq!(lines[1].new_line_no, None);
        assert_eq!(lines[2].old_line_no, None);
        assert_eq!(lines[2].new_line_no, Some(2));
        assert_eq!(lines[3].old_line_no, Some(3));
        assert_eq!(lines[3].new_line_no, Some(3));
        assert_eq!(lines[5].old_line_no, Some(5));
        assert_eq!(lines[5].new_line_no, Some(5));
    }

    #[test]
    fn parse_diff_handles_new_file() {
        let diff = "diff --git a/new.rs b/new.rs
new file mode 100644
index 0000000..abc1234
--- /dev/null
+++ b/new.rs
@@ -0,0 +1 @@
+fn new_fn() {}
";
        let files = parse_diff(diff);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].kind, "added");
        assert_eq!(files[0].hunks[0].lines.len(), 1);
        assert_eq!(files[0].hunks[0].lines[0].kind, "add");
    }

    #[test]
    fn parse_diff_handles_binary() {
        let diff = "diff --git a/image.png b/image.png
index abc..def 100644
Binary files a/image.png and b/image.png differ
";
        let files = parse_diff(diff);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].kind, "binary");
        assert!(files[0].hunks.is_empty());
    }

    #[test]
    fn parse_diff_empty_input() {
        let files = parse_diff("");
        assert!(files.is_empty());
    }

    #[test]
    fn detect_language_returns_correct_language() {
        assert_eq!(detect_language("src/main.rs"), "rust");
        assert_eq!(detect_language("app.py"), "python");
        assert_eq!(detect_language("index.js"), "javascript");
        assert_eq!(detect_language("component.tsx"), "typescript");
        assert_eq!(detect_language("style.css"), "css");
        assert_eq!(detect_language("config.json"), "json");
        assert_eq!(detect_language("Cargo.toml"), "toml");
        assert_eq!(detect_language("unknown.xyz"), "text");
    }

    /// The Files viewer only colors a file whose identifier resolves to a
    /// registered grammar, so every extension the explorer claims has to name
    /// one. A `text` answer here means the file opens monochrome — the shape
    /// the operator reports as "code reads as plain text".
    #[test]
    fn detect_language_names_a_grammar_for_every_common_extension() {
        assert_eq!(detect_language("layout.xml"), "xml");
        assert_eq!(detect_language("schema.xsd"), "xml");
        assert_eq!(detect_language("icon.svg"), "xml");
        assert_eq!(detect_language("feed.rss"), "xml");
        assert_eq!(detect_language("settings.ini"), "ini");
        assert_eq!(detect_language("app.cfg"), "ini");
        assert_eq!(detect_language("nginx.conf"), "ini");
        assert_eq!(detect_language("local.properties"), "ini");
        assert_eq!(detect_language("rules.mk"), "makefile");
        assert_eq!(detect_language("app.dockerfile"), "dockerfile");
        assert_eq!(detect_language("change.diff"), "diff");
        assert_eq!(detect_language("fix.patch"), "diff");
    }

    /// Extensionless files are named by convention, not by suffix: the
    /// explorer has to read the file name or `Dockerfile` opens as plain text
    /// while every other image file colors.
    #[test]
    fn detect_language_reads_extensionless_conventions() {
        assert_eq!(detect_language("Makefile"), "makefile");
        assert_eq!(detect_language("GNUmakefile"), "makefile");
        assert_eq!(detect_language("Dockerfile"), "dockerfile");
        assert_eq!(detect_language("Dockerfile.dev"), "dockerfile");
        assert_eq!(detect_language("deep/nested/Makefile"), "makefile");
    }

    /// The rest of the curated registry: interface and schema
    /// languages whose grammar the app now ships. `zig` and `terraform` have
    /// no highlight.js module to reach, so they stay `text` on purpose.
    #[test]
    fn detect_language_covers_the_interface_languages() {
        assert_eq!(detect_language("service.proto"), "protobuf");
        assert_eq!(detect_language("schema.graphql"), "graphql");
        assert_eq!(detect_language("query.gql"), "graphql");
        assert_eq!(detect_language("AppDelegate.m"), "objectivec");
        assert_eq!(detect_language("Bridge.mm"), "objectivec");
        assert_eq!(detect_language("solve.jl"), "julia");
        assert_eq!(detect_language("server.nim"), "nim");
    }

    // ---- flat file index (the @-mention picker surface) ----

    fn init_git_repo(dir: &std::path::Path) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@oxagent"]);
        run(&["config", "user.name", "OxAgent Test"]);
    }

    fn git_add_and_commit(dir: &std::path::Path) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "init", "--no-gpg-sign"]);
    }

    fn git_run(dir: &std::path::Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    // ---- project tree: a pathspec is never an option ----

    #[tokio::test]
    async fn tree_entries_survive_a_directory_named_like_a_git_switch() {
        // `--` before the pathspec is what makes this work: git reads a
        // leading-dash argument as a switch, so without it `ls-files` exits
        // non-zero and the explorer silently falls back to the filesystem walk.
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        let dashed = dir.path().join("--others");
        std::fs::create_dir_all(&dashed).unwrap();
        std::fs::write(dashed.join("kept.txt"), "x\n").unwrap();
        git_add_and_commit(dir.path());

        let workspace = dir.path().canonicalize().unwrap();
        let entries = build_git_tree(&workspace, &workspace.join("--others"))
            .await
            .expect("git tree");
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "kept.txt" && entry.kind == "file"),
            "a tracked file under a dash-named directory must still be listed"
        );
    }

    // ---- project diff basis: HEAD, staged included, untracked folded in ----

    #[tokio::test]
    async fn project_diff_text_sees_staged_but_uncommitted_changes() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git_add_and_commit(dir.path());
        std::fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
        // Staged, not committed — the plain tree-vs-index diff prints nothing
        // for this, which is exactly what the old basis missed.
        git_run(dir.path(), &["add", "a.txt"]);
        let diff = project_diff_text(&dir.path().canonicalize().unwrap(), None)
            .await
            .expect("diff");
        assert!(diff.contains("+two"), "{diff}");
    }

    #[tokio::test]
    async fn project_diff_text_ignores_committed_changes() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git_add_and_commit(dir.path());
        let diff = project_diff_text(&dir.path().canonicalize().unwrap(), None)
            .await
            .expect("diff");
        assert!(diff.trim().is_empty(), "{diff}");
    }

    #[tokio::test]
    async fn project_diff_text_includes_untracked_files_as_additions() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("README.md"), "readme\n").unwrap();
        git_add_and_commit(dir.path());
        std::fs::write(dir.path().join("new.txt"), "fresh\nlines\n").unwrap();
        let diff = project_diff_text(&dir.path().canonicalize().unwrap(), None)
            .await
            .expect("diff");
        assert!(diff.contains("--- /dev/null"), "{diff}");
        assert!(diff.contains("+++ b/new.txt"), "{diff}");
        assert!(diff.contains("+fresh"), "{diff}");
        let files = parse_diff(&diff);
        let added = files.iter().find(|f| f.new_path == "new.txt").unwrap();
        assert_eq!(added.kind, "added");
        assert_eq!(added.hunks[0].lines.len(), 2);
        assert_eq!(added.hunks[0].lines[0].kind, "add");
    }

    #[tokio::test]
    async fn project_diff_text_scopes_untracked_files_to_the_path() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("README.md"), "readme\n").unwrap();
        git_add_and_commit(dir.path());
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs").join("b.txt"), "beta\n").unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        let diff = project_diff_text(&workspace, Some("a.txt"))
            .await
            .expect("diff");
        assert!(diff.contains("+alpha"), "{diff}");
        assert!(!diff.contains("beta"), "{diff}");
        // A directory scope covers everything beneath it.
        let diff = project_diff_text(&workspace, Some("docs"))
            .await
            .expect("diff");
        assert!(diff.contains("+beta"), "{diff}");
        assert!(!diff.contains("alpha"), "{diff}");
    }

    #[tokio::test]
    async fn project_diff_text_survives_a_repo_with_no_commits() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("solo.txt"), "only\n").unwrap();
        // No HEAD exists yet — the plain-diff fallback plus the untracked
        // sections must still answer.
        let diff = project_diff_text(&dir.path().canonicalize().unwrap(), None)
            .await
            .expect("diff");
        assert!(diff.contains("+only"), "{diff}");
    }

    // ---- non-git workspaces: the whole tree is new ----

    #[tokio::test]
    async fn non_git_diff_serves_the_whole_workspace_as_additions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pagoda.html"), "<h1>pagoda</h1>\n").unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src").join("main.rs"), "fn main() {}\n").unwrap();
        let diff = non_git_diff_text(&dir.path().canonicalize().unwrap(), None)
            .await
            .expect("diff");
        assert!(
            diff.contains("diff --git a/pagoda.html b/pagoda.html"),
            "{diff}"
        );
        assert!(diff.contains("+++ b/src/main.rs"), "{diff}");
        assert!(diff.contains("+<h1>pagoda</h1>"), "{diff}");
        // The sections parse through the same structured path the repo route
        // serves, so the panel cannot tell the two apart.
        let files = parse_diff(&diff);
        assert_eq!(files.len(), 2);
        let added = files.iter().find(|f| f.new_path == "src/main.rs").unwrap();
        assert_eq!(added.kind, "added");
        assert_eq!(added.hunks[0].lines[0].kind, "add");
    }

    #[tokio::test]
    async fn non_git_diff_respects_the_scope_and_skips_junk_dirs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pagoda.html"), "<h1>pagoda</h1>\n").unwrap();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs").join("b.txt"), "beta\n").unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules").join("left-pad")).unwrap();
        std::fs::write(
            dir.path()
                .join("node_modules")
                .join("left-pad")
                .join("index.js"),
            "module.exports = () => 'x'\n",
        )
        .unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        // Scoped to a file: only that file.
        let diff = non_git_diff_text(&workspace, Some("pagoda.html"))
            .await
            .expect("diff");
        assert!(diff.contains("+++ b/pagoda.html"), "{diff}");
        assert!(!diff.contains("beta"), "{diff}");
        // Scoped to a directory: everything beneath it.
        let diff = non_git_diff_text(&workspace, Some("docs"))
            .await
            .expect("diff");
        assert!(diff.contains("+++ b/docs/b.txt"), "{diff}");
        assert!(!diff.contains("pagoda"), "{diff}");
        // Unscoped: dependency trees never answer for themselves.
        let diff = non_git_diff_text(&workspace, None).await.expect("diff");
        assert!(diff.contains("pagoda.html"), "{diff}");
        assert!(!diff.contains("node_modules"), "{diff}");
    }

    #[tokio::test]
    async fn non_git_diff_answers_a_scope_that_is_missing_with_empty_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        let diff = non_git_diff_text(&dir.path().canonicalize().unwrap(), Some("gone.txt"))
            .await
            .expect("diff");
        assert!(diff.is_empty(), "{diff}");
    }

    #[tokio::test]
    async fn project_diff_text_marks_an_untracked_binary_as_binary() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("README.md"), "readme\n").unwrap();
        git_add_and_commit(dir.path());
        std::fs::write(dir.path().join("img.bin"), b"\x00\x01\x02data".as_slice()).unwrap();
        let diff = project_diff_text(&dir.path().canonicalize().unwrap(), None)
            .await
            .expect("diff");
        assert!(
            diff.contains("Binary files a/img.bin and b/img.bin differ"),
            "{diff}"
        );
        let files = parse_diff(&diff);
        let binary = files.iter().find(|f| f.new_path == "img.bin").unwrap();
        assert_eq!(binary.kind, "binary");
        assert!(binary.hunks.is_empty());
    }

    #[tokio::test]
    async fn git_file_index_lists_tracked_and_untracked_but_not_ignored() {
        let dir = tempfile::tempdir().unwrap();
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("README.md"), "readme\n").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "ignored.log\n").unwrap();
        git_add_and_commit(dir.path());
        std::fs::write(dir.path().join("ignored.log"), "never listed\n").unwrap();
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        std::fs::write(dir.path().join("docs").join("draft.md"), "draft\n").unwrap();
        // Modify a tracked file so its dirty status map entry is "modified".
        std::fs::write(dir.path().join("README.md"), "readme changed\n").unwrap();

        let entries = build_git_file_index(dir.path().canonicalize().unwrap().as_path())
            .await
            .expect("git index build");
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(paths.contains(&"README.md"), "{paths:?}");
        assert!(paths.contains(&"docs/draft.md"), "{paths:?}");
        assert!(
            !paths.contains(&"ignored.log"),
            ".gitignore must be respected: {paths:?}"
        );
        let readme = entries.iter().find(|e| e.path == "README.md").unwrap();
        assert_eq!(readme.status, "modified");
        let draft = entries.iter().find(|e| e.path == "docs/draft.md").unwrap();
        assert_eq!(draft.status, "untracked");
        // Files only — a directory never appears as an entry.
        assert!(entries
            .iter()
            .all(|e| !e.path.ends_with('/') && e.name != "docs"));
    }

    #[tokio::test]
    async fn fs_file_index_skips_hidden_and_common_dirs_and_nests() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("root.md"), "x").unwrap();
        std::fs::write(dir.path().join(".hidden"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git").join("config"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("node_modules")).unwrap();
        std::fs::write(dir.path().join("node_modules").join("dep.js"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("target")).unwrap();
        std::fs::write(dir.path().join("target").join("bin.rs"), "x").unwrap();
        std::fs::create_dir_all(dir.path().join("a").join("b")).unwrap();
        std::fs::write(dir.path().join("a").join("b").join("deep.py"), "x").unwrap();

        let entries = build_fs_file_index(dir.path(), dir.path()).await;
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["root.md", "a/b/deep.py"], "{paths:?}");
    }

    #[test]
    fn finalize_file_index_sorts_shallow_first_and_flags_truncation() {
        let entries = |paths: &[&str]| {
            paths
                .iter()
                .map(|path| FileIndexEntry {
                    name: path.rsplit('/').next().unwrap().to_string(),
                    path: path.to_string(),
                    status: String::new(),
                })
                .collect::<Vec<_>>()
        };
        // Shallow-first: depth 0 before depth 1 before depth 2, then path order.
        let (sorted, truncated) = finalize_file_index(entries(&[
            "a/b/c/deep.txt",
            "z.md",
            "a/mid.rs",
            "a/b/inner.md",
        ]));
        assert!(!truncated);
        assert_eq!(
            sorted.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(),
            vec!["z.md", "a/mid.rs", "a/b/inner.md", "a/b/c/deep.txt"]
        );
        // Over the cap → truncated, capped at MAX_FILE_INDEX_ENTRIES.
        let many: Vec<FileIndexEntry> = (0..=MAX_FILE_INDEX_ENTRIES)
            .map(|i| FileIndexEntry {
                name: format!("f{i}.txt"),
                path: format!("f{i}.txt"),
                status: String::new(),
            })
            .collect();
        let (capped, truncated) = finalize_file_index(many);
        assert!(truncated);
        assert_eq!(capped.len(), MAX_FILE_INDEX_ENTRIES);
    }

    #[test]
    fn git_file_index_returns_none_when_git_fails() {
        // An empty tempdir has no .git; run the builder against it directly and
        // it must report None (the caller falls back to the fs walk).
        let dir = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = rt.block_on(build_git_file_index(dir.path()));
        // git ls-files against a non-repo fails → None expected.
        assert!(result.is_none());
    }

    // ---- safe_path adversarial tests (P4.4) ----
    // The canonical workspace is created with canonicalize() so the starts_with
    // check in safe_path compares like-for-like.

    fn setup_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        // Create a file inside so the workspace has content.
        std::fs::write(dir.path().join("hello.txt"), "hi\n").unwrap();
        // Create a subdirectory.
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "fn main() {}\n").unwrap();
        dir
    }

    #[test]
    fn safe_path_allows_legitimate_file() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        let result = safe_path(&workspace, "src/lib.rs");
        assert!(result.is_ok());
        let resolved = result.unwrap();
        assert!(resolved.ends_with("src/lib.rs"));
    }

    #[test]
    fn safe_path_allows_root() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        assert!(safe_path(&workspace, "").is_ok());
        assert!(safe_path(&workspace, ".").is_ok());
        assert!(safe_path(&workspace, "/").is_ok());
    }

    #[test]
    fn safe_path_rejects_traversal() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        // "../../etc/passwd" canonicalizes outside the workspace.
        let result = safe_path(&workspace, "../../etc/passwd");
        assert!(result.is_err(), "traversal must be rejected");
    }

    #[test]
    fn safe_path_rejects_nonexistent() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        // A path that doesn't exist can't be canonicalized — must be rejected.
        let result = safe_path(&workspace, "does_not_exist.rs");
        assert!(result.is_err(), "nonexistent path must be rejected");
    }

    #[test]
    fn safe_path_accepts_an_absolute_path_inside_the_workspace() {
        // A transcript chip names the file the way its tool call did, and an
        // agent reading `/…/workspace/src/lib.rs` hands the explorer an
        // absolute path. Re-rooting that under the workspace answered "Path not
        // found in workspace: Users/…" about a file the workspace holds.
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        let absolute = workspace.join("src/lib.rs");
        let resolved = safe_path(&workspace, absolute.to_str().unwrap())
            .expect("an absolute path inside the workspace resolves");
        assert_eq!(resolved, workspace.join("src/lib.rs"));
    }

    #[test]
    fn safe_path_rejects_an_absolute_path_outside_the_workspace() {
        // The absolute reading must not become a way out of the workspace.
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "no\n").unwrap();
        let absolute = outside.path().join("secret.txt").canonicalize().unwrap();
        let result = safe_path(&workspace, absolute.to_str().unwrap());
        assert!(
            result.is_err(),
            "an absolute path outside the workspace must never resolve"
        );
    }

    // ---- raw-bytes route: free reads with the masked-state boundary ----

    /// The body of an error response as a string, so a test can assert the
    /// dialect (the status alone would not catch a reworded refusal).
    async fn response_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).to_string()
    }

    #[test]
    fn raw_path_serves_a_workspace_image_with_its_mime_and_bytes() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        let png = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
        std::fs::write(workspace.join("shot.png"), png).unwrap();

        let resolved = read_path_free_with_masks(&workspace, "shot.png", &[]).unwrap();
        assert_eq!(resolved, workspace.join("shot.png"));
        let ext = resolved
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        assert_eq!(
            shared::workspace::image_mime_for_extension(&ext),
            Some("image/png")
        );
        assert_eq!(std::fs::read(&resolved).unwrap(), png);
    }

    #[test]
    fn raw_path_accepts_absolute_paths_outside_the_workspace() {
        // Reads are free: a reference image outside the workspace resolves
        // (the file tools' policy — the workspace is not a read boundary).
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let reference = outside.path().join("reference.png");
        std::fs::write(&reference, b"png").unwrap();

        let resolved =
            read_path_free_with_masks(&workspace, &reference.to_string_lossy(), &[]).unwrap();
        assert_eq!(resolved, reference.canonicalize().unwrap());
    }

    #[test]
    fn raw_path_rejects_traversal_and_control_characters() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        for raw in ["../outside.png", "docs/../../outside.png"] {
            let error = read_path_free_with_masks(&workspace, raw, &[]).unwrap_err();
            assert_eq!(error.status(), StatusCode::BAD_REQUEST, "{raw}");
        }
        let error = read_path_free_with_masks(&workspace, "bad\u{7f}name.png", &[]).unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn raw_path_denies_masked_state_with_the_standard_dialect() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();
        let state_dir = dir.path().join("operator-state");
        std::fs::create_dir_all(state_dir.join("nested")).unwrap();
        std::fs::write(state_dir.join("secrets.json"), "{}").unwrap();
        let masks = vec![state_dir.canonicalize().unwrap()];

        // An existing file inside the mask — and a missing one, which the
        // ancestor probe still classifies as masked rather than as a miss.
        for raw in [
            state_dir.join("secrets.json").to_string_lossy().to_string(),
            state_dir
                .join("nested")
                .join("typo.png")
                .to_string_lossy()
                .to_string(),
        ] {
            let error = read_path_free_with_masks(&workspace, &raw, &masks).unwrap_err();
            assert_eq!(error.status(), StatusCode::FORBIDDEN, "{raw}");
        }
        // Without the mask the same file resolves — the mask is the boundary,
        // not the path shape.
        let unmasked = read_path_free_with_masks(
            &workspace,
            &state_dir.join("secrets.json").to_string_lossy(),
            &[],
        );
        assert!(unmasked.is_ok(), "{unmasked:?}");
    }

    #[test]
    fn raw_path_reads_a_workspace_that_lives_inside_a_masked_candidate() {
        // The drill-fixture shape: OXAGENT_CONFIG_DIR names a directory that
        // CONTAINS the session workspace. Masking it wholesale denied every
        // workspace-relative read ("Path 'diagram.png' is masked …") — the
        // carve-out is what keeps a dev instance able to read its own files.
        let dir = setup_workspace();
        let config_dir = dir.path().canonicalize().unwrap();
        let workspace = config_dir.join("workspace").join("session-a");
        std::fs::create_dir_all(workspace.join(".oxagent").join("artifacts")).unwrap();
        std::fs::write(workspace.join("shot.png"), b"png").unwrap();
        std::fs::write(
            workspace
                .join(".oxagent")
                .join("artifacts")
                .join("chart.png"),
            b"png",
        )
        .unwrap();
        // The state dir also holds a secret that must stay denied.
        std::fs::write(config_dir.join("secrets.json"), "{}").unwrap();

        let masks = shared::workspace::workspace_state_masks(vec![config_dir.clone()], &workspace);
        assert!(
            masks.is_empty(),
            "a candidate containing the workspace is dropped: {masks:?}"
        );

        let resolved = read_path_free_with_masks(
            &workspace.canonicalize().unwrap(),
            ".oxagent/artifacts/chart.png",
            &masks,
        );
        assert!(resolved.is_ok(), "{resolved:?}");

        // The operator state dir is still the boundary when it is a sibling of
        // the workspace rather than its parent.
        let other = tempfile::tempdir().unwrap();
        let state_dir = other.path().join("state");
        std::fs::create_dir_all(&state_dir).unwrap();
        std::fs::write(state_dir.join("secrets.json"), "{}").unwrap();
        let masks = shared::workspace::workspace_state_masks(
            vec![state_dir.clone(), config_dir.clone()],
            &workspace,
        );
        assert_eq!(masks, vec![state_dir.canonicalize().unwrap()]);
        let denied = read_path_free_with_masks(
            &workspace.canonicalize().unwrap(),
            &state_dir.join("secrets.json").to_string_lossy(),
            &masks,
        )
        .unwrap_err();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn raw_path_misses_read_in_the_explorer_dialect_inside_the_workspace() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();

        let inside = read_path_free_with_masks(&workspace, "missing.png", &[]).unwrap_err();
        assert_eq!(inside.status(), StatusCode::NOT_FOUND);
        assert!(
            response_text(inside)
                .await
                .contains("Path not found in workspace: missing.png"),
            "inside-workspace misses reuse the explorer's line"
        );

        // A directory resolves but is not a file — same miss, never a stream of
        // directory bytes.
        let directory = read_path_free_with_masks(&workspace, "src", &[]).unwrap_err();
        assert_eq!(directory.status(), StatusCode::NOT_FOUND);

        let outside =
            read_path_free_with_masks(&workspace, "/nonexistent/abs.png", &[]).unwrap_err();
        assert_eq!(outside.status(), StatusCode::NOT_FOUND);
        assert!(
            response_text(outside).await.contains("Path not found: "),
            "an outside miss is an ordinary miss"
        );
    }

    // Symlink creation is a Unix-only API (Windows needs elevated privileges
    // for it, and the escape property is the same canonicalize containment).
    #[test]
    #[cfg(unix)]
    fn safe_path_rejects_symlink_escape() {
        let dir = setup_workspace();
        let workspace = dir.path().canonicalize().unwrap();

        // Create a directory outside the workspace to escape to.
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "password\n").unwrap();

        // Create a symlink inside the workspace pointing outside.
        std::os::unix::fs::symlink(outside.path(), dir.path().join("escape"))
            .expect("symlink creation requires a Unix-like OS");

        // Following the symlink must be rejected — canonicalize resolves it to
        // the outside path, which does not start with the workspace.
        let result = safe_path(&workspace, "escape/secret.txt");
        assert!(result.is_err(), "symlink escape must be rejected");
    }
}
