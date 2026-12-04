//! Session-metadata key namespace rules and the rename drift guard.
//!
//! One rule, applied everywhere (the 0.4.0 changelog entry): **`oxagent` =
//! platform, `oxmark` = eval, `oxloop` = the loop.** Session state is
//! platform state, so every key in `sessions.metadata_json` lives under the
//! `oxagent.` prefix (the constants in [`crate::types`] are the single source
//! of truth). The `oxmark.` prefix is **reserved for eval-scoped** keys —
//! nothing writes it today, and the schema v55 migration moved the last
//! platform keys off it.
//!
//! The [`drift_guard`] test pins this: no non-test Rust may mint a
//! `"oxmark.*"` string literal. New session keys go through a
//! `shared::types` constant so this guard can see them.

#[cfg(test)]
mod tests {

    /// Walk the repo's `crates/` tree and reject any non-test Rust that
    /// hard-codes an `"oxmark.*"` metadata-key literal. Keys must flow through
    /// the `shared::types` constants (the schema v55 migration SQL file is the
    /// one legitimate home of the old spellings — it is `.sql`, not scanned
    /// here, and pure test files are skipped because they legitimately
    /// construct pre-migration rows).
    #[test]
    fn drift_guard() {
        let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates")
            .canonicalize()
            .expect("repo crates/ directory must exist next to the workspace");

        let mut offenders = Vec::new();
        let mut scanned = 0usize;
        visit(&crates_dir, &crates_dir, &mut offenders, &mut scanned);

        assert!(
            scanned > 100,
            "drift guard scanned only {scanned} files — the crates/ walk is broken"
        );
        assert!(
            offenders.is_empty(),
            "hard-coded \"oxmark.*\" metadata literals outside tests \
             (route them through shared::types key constants):\n{}",
            offenders.join("\n")
        );
    }

    fn visit(
        root: &std::path::Path,
        dir: &std::path::Path,
        offenders: &mut Vec<String>,
        scanned: &mut usize,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == "target" || name == ".git" {
                    continue;
                }
                visit(root, &path, offenders, scanned);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();
            // Pure test files legitimately build pre-migration rows.
            if rel.contains("test") {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            *scanned += 1;
            // Inline `#[cfg(test)]` modules are also legitimate test space:
            // only the non-test head of the file is guarded.
            let guarded = content
                .split("#[cfg(test)]")
                .next()
                .unwrap_or("")
                .to_string();
            for (idx, line) in guarded.lines().enumerate() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("//") {
                    continue;
                }
                if line.contains("\"oxmark.") || line.contains("\"oxmark\"") {
                    offenders.push(format!("{}:{}: {}", rel, idx + 1, line.trim()));
                }
            }
        }
    }
}
