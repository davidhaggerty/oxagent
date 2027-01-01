//! Ownership and sweeping for the per-test scratch the suites mint under
//! `std::env::temp_dir()`.
//!
//! Suites used to mint a UUID-named workspace per test and never delete it.
//! One machine collected 282 GB across ~106k such dirs, and a hand-maintained
//! prefix list in three places had already drifted — a prefix that misses the
//! list is swept by nothing, which stranded 605 `oxagent-agent-fleet-pin-test-*`
//! dirs on that machine. So this module owns three things together:
//!
//! 1. `TempArtifact` — the guard that deletes what it mints on `Drop`, so a
//!    finished test leaves nothing behind and the sweep is only a backstop for
//!    a killed run.
//! 2. The prefix list, read from `scripts/test-artifact-prefixes.txt` — the one
//!    file `scripts/clean-test-tmp.sh` also reads, so the shell and the Rust
//!    can no longer disagree about what a suite mints.
//! 3. The age-gated sweep those two share, which reclaims the residue of a run
//!    that was killed before its guards could drop.
//!
//! Every mint goes through a constructor here, and each one refuses a prefix
//! that is not in the shared list — a new suite prefix that skips registration
//! fails at its own call site instead of leaking silently for a month.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

/// A direct child (no shell wrapper) for job deadline and teardown tests.
pub fn spawn_sleeper(seconds: u64) -> std::io::Result<std::process::Child> {
    #[cfg(windows)]
    let mut command = {
        let mut command = std::process::Command::new("powershell.exe");
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep",
            "-Seconds",
        ]);
        command
    };
    #[cfg(not(windows))]
    let mut command = std::process::Command::new("/bin/sleep");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.arg(seconds.to_string()).spawn()
}

/// The one prefix list, shared with `scripts/clean-test-tmp.sh`. Kept as text
/// so the shell can read the same bytes; parsed once on first use.
static PREFIX_FILE_CONTENTS: &str = include_str!("../../../scripts/test-artifact-prefixes.txt");

/// The sweep script, read by `temp_artifact_prefixes_agree_with_the_sweep_script`
/// to prove it delegates to `PREFIX_FILE` instead of restating the list.
#[cfg(test)]
const SWEEP_SCRIPT: &str = include_str!("../../../scripts/clean-test-tmp.sh");

/// The sweep script's own reference to the shared list. If that reference is
/// renamed or dropped, the script goes back to hardcoding prefixes and this
/// constant stops matching.
#[cfg(test)]
const SWEEP_SCRIPT_PREFIX_SOURCE: &str = "test-artifact-prefixes.txt";

/// Residue of a run that was killed mid-test never reaches its guard's `Drop`,
/// so the sweep stays — but it only has to cover crashed runs, which is why the
/// cutoff can stay generous enough that a concurrently running suite is never a
/// candidate.
const SWEEP_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Every prefix the suites mint, in the order `test-artifact-prefixes.txt`
/// declares them.
pub fn temp_artifact_prefixes() -> &'static [&'static str] {
    static PREFIXES: LazyLock<Vec<&'static str>> =
        LazyLock::new(|| parse_prefixes(PREFIX_FILE_CONTENTS));
    &PREFIXES
}

fn parse_prefixes(contents: &'static str) -> Vec<&'static str> {
    contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
}

/// A scratch path a suite minted, removed when the guard drops.
///
/// Derefs to `Path`, so call sites read the same as they did against the bare
/// `PathBuf` this replaces — `persistent_store(&workspace)` and
/// `workspace.join(..)` keep working unchanged.
#[derive(Debug)]
pub struct TempArtifact {
    path: PathBuf,
}

impl TempArtifact {
    /// Mint a workspace directory and create it.
    pub fn workspace(prefix: &str) -> Self {
        let path = mint(prefix, "");
        std::fs::create_dir_all(&path)
            .unwrap_or_else(|error| panic!("temp workspace {}: {error}", path.display()));
        Self { path }
    }

    /// Mint a path that stays uncreated until the test's own step creates it —
    /// a config-file stand-in whose absence is part of what is under test. The
    /// guard still removes it, and removes nothing if it never appeared.
    pub fn uncreated_path(prefix: &str, extension: &str) -> Self {
        Self {
            path: mint(prefix, extension),
        }
    }

    /// Mint a path no guard owns — for artifacts whose file only appears later,
    /// when the runtime writes it under a path it was handed at construction.
    /// A guard here would drop at the end of the minting statement and delete a
    /// file the test is still using, so these are sweep-owned instead: the path
    /// is a config stand-in of a few hundred bytes, not a workspace carrying a
    /// SQLite database, and the sweep reclaims it once it is older than any
    /// live run.
    pub fn unowned_path(prefix: &str, extension: &str) -> PathBuf {
        mint(prefix, extension)
    }

    /// The path this guard owns.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Deref for TempArtifact {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempArtifact {
    fn drop(&mut self) {
        remove_artifact(&self.path);
    }
}

fn mint(prefix: &str, extension: &str) -> PathBuf {
    let name = format!("{prefix}-{}", uuid::Uuid::new_v4());
    assert!(
        is_registered_prefix(&name),
        "test prefix `{prefix}-` is covered by no entry in scripts/test-artifact-prefixes.txt — \
         nothing sweeps it, so register it there first"
    );
    sweep_stale_test_artifacts_once();
    std::env::temp_dir().join(format!("{name}{extension}"))
}

/// Whether any registered prefix claims `name`. Suites share prefixes by
/// family — `oxagent-http-test-config-` is covered by `oxagent-http-test-` —
/// so registration is a match, not an equality.
fn is_registered_prefix(name: &str) -> bool {
    temp_artifact_prefixes()
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

fn remove_artifact(path: &Path) -> bool {
    let removed = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    match removed {
        Ok(()) => true,
        // A path the test never created is the normal case for
        // `uncreated_path`, and a workspace another handle still holds open
        // cannot always be removed on every platform. Cleanup is best-effort
        // by design: the sweep owns whatever these leave.
        Err(_) => {
            // Cleanup runs from Drop, including mid-unwind on Windows where
            // open handles or AV scans can lock files: a second panic there
            // aborts the whole test process and hides the original failure.
            false
        }
    }
}

/// An artifact is sweepable when a suite-minted prefix made it and it went
/// untouched past `cutoff` — fresh artifacts belong to a concurrently running
/// suite and are never candidates.
pub fn is_sweepable_test_artifact(name: &str, modified: SystemTime, cutoff: SystemTime) -> bool {
    modified < cutoff && is_registered_prefix(name)
}

/// Remove every sweepable artifact directly under `root`, returning how many.
pub fn sweep_stale_test_artifacts(root: &Path, cutoff: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if !is_sweepable_test_artifact(&name, modified, cutoff) {
            continue;
        }
        if remove_artifact(&entry.path()) {
            removed += 1;
        }
    }
    removed
}

/// Sweep the system temp dir once per test binary, on the first mint. This is
/// the backstop for a killed run; the guards handle every run that finishes.
pub fn sweep_stale_test_artifacts_once() {
    static SWEPT: LazyLock<()> = LazyLock::new(|| {
        let cutoff = SystemTime::now()
            .checked_sub(SWEEP_AGE)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        sweep_stale_test_artifacts(&std::env::temp_dir(), cutoff);
    });
    LazyLock::force(&SWEPT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prefix_file_parses_and_names_nothing_foreign() {
        let prefixes = temp_artifact_prefixes();
        assert!(!prefixes.is_empty(), "the shared prefix file is empty");
        for prefix in prefixes {
            assert!(
                prefix.ends_with('-'),
                "prefix `{prefix}` must end at a `-` so it matches only its own artifacts"
            );
        }
        let unique: std::collections::BTreeSet<_> = prefixes.iter().collect();
        assert_eq!(
            unique.len(),
            prefixes.len(),
            "a prefix is declared twice in test-artifact-prefixes.txt"
        );
    }

    #[test]
    fn an_unregistered_prefix_is_refused_at_its_own_call_site() {
        let error = std::panic::catch_unwind(|| TempArtifact::workspace("oxagent-not-a-suite"));
        let panicked = error.is_err();
        if panicked {
            // The panic message is the contract; re-check it by minting a
            // registered prefix to prove the assert is prefix-specific.
            TempArtifact::workspace("oxagent-http-test");
        }
        assert!(panicked, "an unregistered prefix minted an artifact");
    }

    #[test]
    fn a_guard_deletes_the_workspace_it_minted() {
        let temp = std::env::temp_dir();
        let ours = TempArtifact::workspace("oxagent-http-test");
        let path = ours.path().to_path_buf();
        std::fs::write(path.join("artifact.txt"), "payload").unwrap();
        assert!(path.exists());
        drop(ours);
        assert!(!path.exists(), "{} survived its guard", path.display());
        // Nothing of ours is left for the sweep either.
        let names: Vec<String> = std::fs::read_dir(&temp)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !names
                .iter()
                .any(|name| name.contains(path.file_name().unwrap().to_str().unwrap())),
            "guard left {path:?} behind in {temp:?}"
        );
    }

    #[test]
    fn a_guard_over_a_path_that_never_appeared_drops_clean() {
        let artifact = TempArtifact::uncreated_path("oxagent-http-test-config", ".toml");
        let path = artifact.path().to_path_buf();
        assert!(!path.exists());
        drop(artifact);
        assert!(!path.exists());
    }

    #[test]
    fn a_guard_deletes_a_config_file_the_test_wrote() {
        let artifact = TempArtifact::uncreated_path("oxagent-http-test-config", ".toml");
        let path = artifact.path().to_path_buf();
        std::fs::write(&path, "[agent]\n").unwrap();
        drop(artifact);
        assert!(!path.exists(), "{} survived its guard", path.display());
    }

    /// Both sweep tests get a private root rather than the system temp dir:
    /// tests run concurrently, so a shared root has one test's sweep eating
    /// another's probes.
    fn probe_root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn probe_dir(root: &Path, prefix: &str) -> PathBuf {
        let path = root.join(format!("{prefix}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn sweep_targets_only_suite_prefixes_and_only_past_the_cutoff() {
        let temp = probe_root();
        let ours = probe_dir(temp.path(), "oxagent-http-test-sweep-probe");
        let foreign = probe_dir(temp.path(), "zcode-sweep-probe");
        let ours_name = ours.file_name().unwrap().to_str().unwrap().to_string();
        let foreign_name = foreign.file_name().unwrap().to_str().unwrap().to_string();

        let now = SystemTime::now();
        let hour_ago = now - Duration::from_secs(3600);
        // Prefix-matched and past the cutoff: sweepable. Same age under a
        // foreign prefix, or prefix-matched but fresh: never.
        assert!(is_sweepable_test_artifact(&ours_name, hour_ago, now));
        assert!(!is_sweepable_test_artifact(&foreign_name, hour_ago, now));
        assert!(!is_sweepable_test_artifact(&ours_name, now, now));

        // End-to-end at the production cutoff: both probes are fresh, so a real
        // sweep keeps them and can never eat a live run's dirs.
        sweep_stale_test_artifacts(temp.path(), now - SWEEP_AGE);
        assert!(ours.exists());
        assert!(foreign.exists());
    }

    #[test]
    fn the_sweep_reclaims_a_stale_artifact_and_leaves_a_foreign_one() {
        let temp = probe_root();
        let stale = probe_dir(temp.path(), "oxagent-http-test-stale-probe");
        let foreign = probe_dir(temp.path(), "zcode-stale-probe");
        // Backdate one probe so it is genuinely older than the cutoff.
        let two_days_ago = SystemTime::now() - Duration::from_secs(2 * 24 * 60 * 60);
        filetime::set_file_mtime(&stale, two_days_ago.into()).unwrap();

        let removed = sweep_stale_test_artifacts(temp.path(), SystemTime::now() - SWEEP_AGE);
        assert_eq!(removed, 1, "only the stale suite artifact is a candidate");
        assert!(!stale.exists(), "a stale suite artifact survived the sweep");
        assert!(foreign.exists(), "the sweep touched a foreign prefix");
    }

    #[test]
    fn temp_artifact_prefixes_agree_with_the_sweep_script() {
        assert!(
            SWEEP_SCRIPT.contains(SWEEP_SCRIPT_PREFIX_SOURCE),
            "scripts/clean-test-tmp.sh no longer reads scripts/{SWEEP_SCRIPT_PREFIX_SOURCE} — \
             it would fall back to a hand-maintained copy of the prefix list"
        );
        for prefix in temp_artifact_prefixes() {
            assert!(
                !SWEEP_SCRIPT.contains(prefix),
                "scripts/clean-test-tmp.sh restates the prefix `{prefix}` inline; the shared \
                 file is the only place a suite prefix belongs"
            );
        }
    }
}
