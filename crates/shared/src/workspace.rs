//! Workspace path and walking rules shared by the harness's surfaces.

use std::path::{Path, PathBuf};

/// Dependency and build-output directory names that are never source and are
/// pruned from recursive workspace walks (grep/glob/list). The agent-crate
/// walkers (repo map, instruction discovery, summarize) keep their own scoped
/// lists; this is the canonical one for the workspace tools. A walk that
/// starts inside one of these directories is honored — pruning applies to
/// directories encountered during descent, never to the caller's explicit
/// starting path.
pub const BUILD_ARTIFACT_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "dist",
    "build",
    "out",
    ".next",
    "__pycache__",
    ".venv",
    "venv",
    // The benchmark artifact store: app-support by default, pruned by name in
    // case a workspace ever points at (or copies) it.
    "oxagent-artifacts",
];

/// Whether a directory name encountered during a recursive workspace walk is
/// pruned (see [`BUILD_ARTIFACT_DIRS`]).
pub fn is_build_artifact_dir(name: &str) -> bool {
    BUILD_ARTIFACT_DIRS.contains(&name)
}

/// Image MIME types by file extension — the single image map the agent's
/// `view_image` tool and the gateway's raw-bytes route share, so a file the
/// model can see is a file a client can display. Callers lowercase the
/// extension first. Kept tight on purpose: the runner attaches whatever bytes
/// a match emits as an image part, so a wrong MIME would confuse the provider.
pub fn image_mime_for_extension(extension: &str) -> Option<&'static str> {
    match extension {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// Audio MIME types by file extension — the map the gateway's raw-bytes route
/// uses to admit a playable file for the desktop's `<audio>` viewer. A sibling
/// of [`image_mime_for_extension`], never a widening of it: that map feeds the
/// agent's `view_image` path, where a match becomes an image part handed to the
/// provider, and audio bytes are not one. Callers lowercase the extension
/// first.
pub fn audio_mime_for_extension(extension: &str) -> Option<&'static str> {
    match extension {
        "mp3" => Some("audio/mpeg"),
        "wav" | "wave" => Some("audio/wav"),
        "m4a" => Some("audio/mp4"),
        "aac" => Some("audio/aac"),
        "flac" => Some("audio/flac"),
        "ogg" => Some("audio/ogg"),
        "opus" => Some("audio/opus"),
        "weba" => Some("audio/webm"),
        _ => None,
    }
}

/// The `format` an audio attachment carries on the wire, keyed by extension.
///
/// The OpenAI-compatible chat-completions `input_audio` part accepts exactly
/// two values, `wav` and `mp3`. `None` means the container is playable in the
/// Files panel but cannot be sent to a model — the caller refuses it with an
/// actionable message rather than putting an unsupported `format` on the wire
/// and letting the provider 400.
pub fn provider_audio_format(extension: &str) -> Option<&'static str> {
    match extension {
        "wav" | "wave" => Some("wav"),
        "mp3" => Some("mp3"),
        _ => None,
    }
}

/// Ceiling on one audio attachment read onto the wire. The bytes are read
/// whole and base64-encoded into a single request body (4/3 inflation), so
/// this is a payload bound, not a duration one: 10 MiB is roughly a minute of
/// CD-quality WAV or forty minutes of 320 kbps MP3, and it keeps the encoded
/// part comfortably inside the desktop proxy's 16 MiB response body cap on the
/// way back.
pub const MAX_AUDIO_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// The MIME for any media type a viewer can render — an image (the Files
/// panel's `<img>`) or audio (its `<audio>`). `None` for everything else, so
/// the caller keeps its own refusal dialect rather than serving an untyped
/// blob.
pub fn media_mime_for_extension(extension: &str) -> Option<&'static str> {
    image_mime_for_extension(extension).or_else(|| audio_mime_for_extension(extension))
}

/// The nearest EXISTING ancestor of `path`, canonicalized — the classifier
/// that survives symlinked roots (macOS `/tmp` → `/private/tmp`) when the path
/// itself cannot be canonicalized. `None` when no ancestor resolves.
pub fn canonical_nearest_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .skip(1)
        .find_map(|ancestor| ancestor.canonicalize().ok())
}

/// The denial message for a path inside the masked operator-state set — the
/// one dialect every surface that refuses a masked read or write speaks, so a
/// refusal is recognizable across the tools and the gateway. It names the
/// sanctioned alternatives for diagnostics and provider setup.
pub fn masked_state_denial_message(path: &Path, disposition: &str) -> String {
    format!(
        "Path '{}' is masked (operator credentials/state) — not {disposition}. \
         For session or run diagnostics, use `memory_query` (rollup `session_overview`); \
         it does not read log files. Credentials and config are operator-only: a model server on this machine is \
         registered with the `provider_setup` tool (loopback only, no API key), and a \
         cloud provider is added by the operator in Settings → Providers.",
        path.display()
    )
}

/// The operator-state masks that apply to a workspace: the candidate set (see
/// `config::masked_state_dir_candidates`) minus any candidate that contains the
/// workspace. That exclusion is load-bearing: a candidate CONTAINING the
/// workspace would deny the agent its own working directory — the live shape is
/// a dev instance whose `OXAGENT_CONFIG_DIR` holds its workspace, where every
/// workspace-relative read came back "masked", and the same rule keeps the
/// shell's bind mounts coherent.
///
/// A candidate sitting INSIDE the workspace is kept and masks that subtree.
/// The dev pattern for an isolated instance is exactly
/// `OXAGENT_CONFIG_DIR=<workspace>/.cfg`, and that directory holds
/// `gateway-token`, `secrets.json`, and the MCP server headers — dropping it
/// from the set would hand the agent's own read/write tools the operator's
/// credentials, which is the boundary this set exists to hold.
///
/// Canonicalized (a symlinked spelling compares unequal against the resolved
/// path), deduped, existing directories only.
pub fn workspace_state_masks(candidates: Vec<PathBuf>, workspace: &Path) -> Vec<PathBuf> {
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf());
    let mut masks: Vec<PathBuf> = Vec::new();
    for path in candidates {
        let Ok(path) = path.canonicalize() else {
            continue;
        };
        if !path.is_dir() || workspace.starts_with(&path) {
            continue;
        }
        if !masks.contains(&path) {
            masks.push(path);
        }
    }
    masks
}

/// `Some(message)` when `full_path` lands inside one of `masks` (the operator
/// state directories — see `config::masked_state_dir_candidates`), `None`
/// otherwise. Checked on the canonical path (existing target) and on the
/// nearest existing ancestor (missing target inside a masked dir), so a bad
/// spelling inside the masked set reports as masked rather than as an ordinary
/// miss. `disposition` names the refused action ("readable" / "writable") in
/// the denial dialect.
pub fn masked_state_denial(
    masks: &[PathBuf],
    full_path: &Path,
    path: &Path,
    disposition: &str,
) -> Option<String> {
    masked_state_denial_with_grants(masks, &[], full_path, path, disposition)
}

/// [`masked_state_denial`] with operator grants: a path inside a mask is still
/// refused unless it resolves inside one of `grants`.
///
/// The mask set answers "is this operator state", not "does this hold a
/// secret" — the config dir is both. A grant names the entries a caller has
/// already decided are safe to expose (full access reads the live config and
/// the gateway logs so a run can diagnose its own routing). Grants narrow the
/// mask; they never widen past it, and an empty grant set is the plain denial.
pub fn masked_state_denial_with_grants(
    masks: &[PathBuf],
    grants: &[PathBuf],
    full_path: &Path,
    path: &Path,
    disposition: &str,
) -> Option<String> {
    if masks.is_empty() {
        return None;
    }
    // The resolved target decides. Only a target that cannot be resolved
    // (missing, or a spelling whose leaf does not exist yet) falls back to the
    // nearest existing ancestor, so a bad spelling inside a masked dir reports
    // as masked rather than as an ordinary miss. The ancestor must never
    // re-deny a *resolved* target: a granted file inside a masked directory
    // would otherwise be denied by its own parent.
    let canonical = full_path
        .canonicalize()
        .ok()
        .or_else(|| canonical_nearest_ancestor(full_path).and_then(|a| a.canonicalize().ok()))?;
    if grants.iter().any(|grant| canonical.starts_with(grant)) {
        return None;
    }
    if masks.iter().any(|mask| canonical.starts_with(mask)) {
        return Some(masked_state_denial_message(path, disposition));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F8: the mask set keeps a state dir that lives *inside* the workspace —
    /// `OXAGENT_CONFIG_DIR=<workspace>/.cfg` is how an instance is isolated,
    /// and that directory holds `gateway-token` and `secrets.json`. Only a
    /// candidate that CONTAINS the workspace is dropped (the agent must keep
    /// its own working directory).
    #[test]
    fn state_masks_keep_a_workspace_descendant_and_drop_an_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        let in_tree = workspace.join(".cfg");
        let outside = dir.path().join("state");
        for path in [&workspace, &in_tree, &outside] {
            std::fs::create_dir_all(path).unwrap();
        }

        let masks = workspace_state_masks(vec![in_tree.clone(), outside.clone()], &workspace);
        assert_eq!(
            masks,
            vec![
                in_tree.canonicalize().unwrap(),
                outside.canonicalize().unwrap()
            ],
            "an in-tree state dir is masked alongside an out-of-tree one"
        );

        for ancestor in [workspace.clone(), dir.path().to_path_buf()] {
            let masks = workspace_state_masks(vec![ancestor.clone()], &workspace);
            assert!(
                masks.is_empty(),
                "{} contains the workspace and must be dropped: {masks:?}",
                ancestor.display()
            );
        }
    }

    #[test]
    fn build_artifact_dir_membership() {
        for name in ["target", "node_modules", "dist", "build", "__pycache__"] {
            assert!(is_build_artifact_dir(name), "{name} should be pruned");
        }
        // Source-bearing names are never pruned — `vendor` is committed source
        // in Go ecosystems, `crates`/`src` are the workspace itself.
        for name in ["vendor", "crates", "src", "apps", "docs"] {
            assert!(!is_build_artifact_dir(name), "{name} must stay searchable");
        }
    }

    #[test]
    fn image_mime_map_is_extension_only_and_case_sensitive() {
        assert_eq!(image_mime_for_extension("png"), Some("image/png"));
        assert_eq!(image_mime_for_extension("jpg"), Some("image/jpeg"));
        assert_eq!(image_mime_for_extension("jpeg"), Some("image/jpeg"));
        assert_eq!(image_mime_for_extension("gif"), Some("image/gif"));
        assert_eq!(image_mime_for_extension("webp"), Some("image/webp"));
        // Lowercased by the caller — `JPG` is not a second spelling here.
        assert_eq!(image_mime_for_extension("JPG"), None);
        assert_eq!(image_mime_for_extension("svg"), None);
        assert_eq!(image_mime_for_extension(""), None);
    }

    #[test]
    fn audio_mime_map_is_extension_only_and_case_sensitive() {
        assert_eq!(audio_mime_for_extension("mp3"), Some("audio/mpeg"));
        assert_eq!(audio_mime_for_extension("wav"), Some("audio/wav"));
        assert_eq!(audio_mime_for_extension("m4a"), Some("audio/mp4"));
        assert_eq!(audio_mime_for_extension("aac"), Some("audio/aac"));
        assert_eq!(audio_mime_for_extension("flac"), Some("audio/flac"));
        assert_eq!(audio_mime_for_extension("ogg"), Some("audio/ogg"));
        assert_eq!(audio_mime_for_extension("opus"), Some("audio/opus"));
        assert_eq!(audio_mime_for_extension("weba"), Some("audio/webm"));
        // Lowercased by the caller — `MP3` is not a second spelling here.
        assert_eq!(audio_mime_for_extension("MP3"), None);
        // A still image is not audio: the maps are siblings, never merged.
        assert_eq!(audio_mime_for_extension("png"), None);
        assert_eq!(audio_mime_for_extension(""), None);
    }

    #[test]
    fn provider_audio_format_is_wav_or_mp3_or_nothing() {
        assert_eq!(provider_audio_format("wav"), Some("wav"));
        assert_eq!(provider_audio_format("wave"), Some("wav"));
        assert_eq!(provider_audio_format("mp3"), Some("mp3"));
        // Playable in the Files panel, but the wire has no slot for these.
        for extension in ["m4a", "aac", "flac", "ogg", "opus", "weba", "png", ""] {
            assert_eq!(provider_audio_format(extension), None, "{extension}");
        }
    }

    #[test]
    fn media_map_admits_both_families_and_nothing_else() {
        for extension in ["png", "jpg", "jpeg", "gif", "webp", "mp3", "wav", "m4a"] {
            assert!(
                media_mime_for_extension(extension).is_some(),
                "{extension} is media a viewer renders"
            );
        }
        for extension in ["txt", "rs", "bin", "svg", ""] {
            assert_eq!(media_mime_for_extension(extension), None, "{extension}");
        }
    }

    #[test]
    fn masked_state_denial_names_the_disposition_and_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("operator-state");
        std::fs::create_dir_all(state.join("inner")).unwrap();
        std::fs::write(state.join("secrets.json"), "{}").unwrap();
        let masks = vec![state.canonicalize().unwrap()];

        // An existing file inside the mask.
        let secret = state.join("secrets.json");
        let message = masked_state_denial(&masks, &secret, &secret, "readable").unwrap();
        assert!(
            message.contains("is masked (operator credentials/state)"),
            "{message}"
        );
        assert!(message.contains("not readable"), "{message}");
        assert!(message.contains("memory_query"), "{message}");
        // The refusal names the sanctioned alternative, so an agent that hits
        // the boundary does not retry the config dir or reach for a cloud
        // endpoint of its own.
        assert!(message.contains("provider_setup"), "{message}");
        assert!(message.contains("Settings → Providers"), "{message}");

        // A missing file inside a masked directory — the ancestor probe
        // classifies it, so the refusal is the boundary, not a miss.
        let missing = state.join("inner").join("typo.json");
        assert!(masked_state_denial(&masks, &missing, &missing, "readable").is_some());

        // Outside the mask, and with no masks at all.
        let outside = dir.path().join("workspace-file.txt");
        assert!(masked_state_denial(&masks, &outside, &outside, "readable").is_none());
        assert!(masked_state_denial(&[], &secret, &secret, "readable").is_none());
    }

    #[test]
    fn canonical_nearest_ancestor_resolves_the_parent_chain() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a").join("b")).unwrap();
        let missing = dir.path().join("a").join("b").join("nope.txt");
        let ancestor = canonical_nearest_ancestor(&missing).expect("parent chain resolves");
        assert_eq!(
            ancestor,
            dir.path().join("a").join("b").canonicalize().unwrap()
        );
    }
}
