//! Shared test helpers for the `oxagent` bin's single test binary.
//!
//! Every module's `#[cfg(test)]` suite runs in ONE process, so process-global
//! hazards in any test can corrupt any other test's fixtures.

/// The REPL write path runs in a spawned child of this binary (see
/// `tests::append_history_entry`), because rustyline's history save narrows
/// the process umask and production `create_dir_all` calls in the same test
/// process would land 0600 inside that window. These helpers are defense in
/// depth for that same hazard: they repair the mode of every directory they
/// create, so a regression in the containment shows up as one red test
/// instead of a cascade of EACCES in unrelated suites. Prefer them over a
/// bare `tempfile::tempdir()` anywhere in this crate's tests. Windows has
/// no umask.
pub(crate) fn writable_tempdir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
            .expect("chmod tempdir");
    }
    dir
}

/// `create_dir_all` with the same umask repair as [`writable_tempdir`],
/// applied to every level as it is created.
///
/// A `create_dir_all` that runs while the process umask is narrowed
/// materializes each intermediate with the narrowed umask (`0o700` →
/// `0o600`, no execute bit), so the next level's `mkdir` fails with EACCES.
/// Repairing each level the moment it appears is deterministic — umask
/// changes never affect existing paths — so every level this helper creates
/// stays traversable for the rest of the test.
pub(crate) fn writable_create_dir_all(path: &std::path::Path) -> std::io::Result<()> {
    let mut built = std::path::PathBuf::new();
    for component in path.components() {
        built.push(component);
        if !built.exists() {
            std::fs::create_dir(&built)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&built, std::fs::Permissions::from_mode(0o700))?;
            }
        }
    }
    Ok(())
}

/// Serializes the tests that write a process-global environment variable.
///
/// The environment is one process-wide map, and this crate's tests share a
/// single binary: a test that sets a var is writing state every other test
/// reads. `OXAGENT_GATEWAY_TOKEN` is an *operator* variable, so an
/// unguarded write both leaks into unrelated readers and destroys a value the
/// operator actually exported. `ScopedEnv` fixes both by holding this lock for
/// the test's whole duration and putting the variable back on drop.
static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Exclusive, panic-safe scope for one environment variable.
///
/// Holds [`TEST_ENV_LOCK`] and restores `key` to exactly what it found —
/// including "unset", and including the operator's own exported value, which
/// a bare `remove_var` would destroy.
pub(crate) struct ScopedEnv {
    _lock: std::sync::MutexGuard<'static, ()>,
    key: &'static str,
    prior: Option<std::ffi::OsString>,
}

impl ScopedEnv {
    /// Sets `key` for the duration of the guard.
    pub(crate) fn set(key: &'static str, value: &str) -> Self {
        // A panicking test poisons the mutex; recovering the guard keeps that
        // one failure from cascading into every later test.
        let lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prior = std::env::var_os(key);
        std::env::set_var(key, value);
        Self {
            _lock: lock,
            key,
            prior,
        }
    }

    /// Replaces the value while still holding the lock — for a test that
    /// walks one variable through several states.
    pub(crate) fn set_value(&self, value: &str) {
        std::env::set_var(self.key, value);
    }

    /// Unsets the variable while still holding the lock, so the "no env
    /// override" branches below see the operator's real environment only.
    pub(crate) fn unset(&self) {
        std::env::remove_var(self.key);
    }
}

impl Drop for ScopedEnv {
    fn drop(&mut self) {
        match self.prior.take() {
            Some(prior) => std::env::set_var(self.key, prior),
            None => std::env::remove_var(self.key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ScopedEnv;

    /// `OXAGENT_GATEWAY_TOKEN` is an operator variable, so the failure this
    /// guards against is not just a race between tests: the old test called
    /// `remove_var` outright, which would delete a token the operator really
    /// had exported — for the rest of the run, and on their machine.
    #[test]
    fn scoped_env_restores_the_value_it_found() {
        const KEY: &str = "OXAGENT_TEST_SCOPED_ENV_RESTORE";
        // Seed as though the operator had exported this one. No guard is held
        // yet, and no other test in this binary touches KEY, so the unguarded
        // write here cannot race — the guard's own re-entrancy would.
        std::env::set_var(KEY, "operator-value");
        {
            let _env = ScopedEnv::set(KEY, "test-value");
            assert_eq!(std::env::var(KEY).unwrap(), "test-value");
        }
        assert_eq!(
            std::env::var(KEY).unwrap(),
            "operator-value",
            "the guard must put the pre-existing value back, not remove it"
        );
        std::env::remove_var(KEY);
    }
}
