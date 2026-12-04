//! The environment a spawned child inherits.
//!
//! Two families build one. The sandboxed tool child
//! (`crates/tools/src/builtin/mod.rs`) and an operator-configured MCP
//! server (`crates/mcp/src/client.rs`) both start from `env_clear` and
//! add a fixed allowlist — arbitrary host variables are deliberately not
//! forwarded, so a machine fact a toolchain needs is declared once in
//! config instead of being rediscovered per session.
//!
//! The families diverge where they must: a tool child gets scratch
//! `HOME`/`TMPDIR`, the `OXAGENT_SANDBOX` marker, and a synthetic git
//! identity (its scratch `HOME` hides the operator's gitconfig), while an
//! MCP server gets the **real** `HOME`/`TMPDIR` because `uvx`/`npx` need
//! real package caches — it is operator-installed trusted tooling named
//! in `config.toml`, not a model-authored command.
//!
//! Everything else is one rule, enforced here: the locale and terminal
//! settings a non-interactive child needs, and the name of the user who
//! launched us. [`apply_child_env_baseline`] is that rule; each family
//! applies its own delta on top of it, so a hygiene fix cannot be made in
//! one family and missed in the other.

use std::ffi::OsStr;
use std::sync::OnceLock;

/// The invoking user's name and logname, resolved once per process.
static HOST_USER_IDENTITY: OnceLock<Option<(String, String)>> = OnceLock::new();

/// The invoking user's name, resolved once per process: the host env's
/// identity variables first (`USER`/`LOGNAME`/`USERNAME`), then `id -un`
/// for hosts that launch the gateway without them (GUI launch agents
/// commonly strip the whole environment). A child's environment is built
/// from `env_clear` plus a fixed allowlist, so without this the child has
/// no identity at all — and tools probe it: `xcodegen` hard-aborts with
/// "Couldn't find current username" when `USER` is unset.
pub fn host_user_identity() -> Option<(String, String)> {
    HOST_USER_IDENTITY
        .get_or_init(|| {
            resolve_user_identity(
                |name| std::env::var(name).ok(),
                || {
                    std::process::Command::new("id")
                        .arg("-un")
                        .output()
                        .ok()
                        .filter(|output| output.status.success())
                        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
                        .filter(|name| !name.is_empty())
                },
            )
        })
        .clone()
}

/// The identity rule itself, over injected sources so the fallback is
/// testable without mutating this process's environment: the first
/// non-empty of `USER`/`LOGNAME`/`USERNAME` wins, else the `id -un`
/// probe, else nothing. The probe's answer is used as both the name and
/// the logname — a child's logname is not a fact we have.
fn resolve_user_identity(
    from_env: impl Fn(&str) -> Option<String>,
    probe_username: impl Fn() -> Option<String>,
) -> Option<(String, String)> {
    let cleaned = |value: Option<String>| {
        value
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
    };
    let name = ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|variable| cleaned(from_env(variable)))
        .or_else(|| cleaned(probe_username()))?;
    Some((name.clone(), name))
}

/// The family-neutral half of a child environment: locale, terminal
/// hygiene, and the invoking user's name. `set` applies one variable to
/// the caller's own command type, so the sync (`std::process`) and async
/// (`tokio::process`) spawn families share this one rule without a shared
/// trait or a new dependency edge. Apply it **after** the family has set
/// its own `PATH`/`HOME`/`TMPDIR`, and before its configured extras — a
/// machine fact declared in config is meant to win over a default here.
pub fn apply_child_env_baseline(mut set: impl FnMut(&str, &OsStr)) {
    set("LANG", OsStr::new("en_US.UTF-8"));
    set("LC_ALL", OsStr::new("en_US.UTF-8"));
    set("TERM", OsStr::new("dumb"));
    set("NO_COLOR", OsStr::new("1"));
    // Identity: a name only. HOME stays the family's own choice, so
    // nothing user-owned is exposed by passing the name along.
    if let Some((user, logname)) = host_user_identity() {
        set("USER", OsStr::new(&user));
        set("LOGNAME", OsStr::new(&logname));
        set("USERNAME", OsStr::new(&user));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Compose the baseline into a map so a test can read what a child
    /// would actually receive, without spawning one.
    fn composed_baseline() -> BTreeMap<String, String> {
        let mut composed = BTreeMap::new();
        apply_child_env_baseline(|key, value| {
            composed.insert(key.to_string(), value.to_string_lossy().into_owned());
        });
        composed
    }

    #[test]
    fn the_baseline_is_locale_terminal_hygiene_and_identity() {
        let composed = composed_baseline();
        assert_eq!(
            composed.get("LANG").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert_eq!(
            composed.get("LC_ALL").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert_eq!(composed.get("TERM").map(String::as_str), Some("dumb"));
        assert_eq!(composed.get("NO_COLOR").map(String::as_str), Some("1"));
        // Identity is all-or-nothing and always all three spellings: a
        // child that learns `USER` must not be missing `USERNAME`.
        match host_user_identity() {
            Some((user, logname)) => {
                assert_eq!(composed.get("USER"), Some(&user));
                assert_eq!(composed.get("LOGNAME"), Some(&logname));
                assert_eq!(composed.get("USERNAME"), Some(&user));
            }
            None => {
                assert!(!composed.contains_key("USER"));
                assert!(!composed.contains_key("LOGNAME"));
                assert!(!composed.contains_key("USERNAME"));
            }
        }
    }

    #[test]
    fn identity_prefers_the_host_env_over_the_probe() {
        let resolved = resolve_user_identity(
            |name| (name == "LOGNAME").then(|| "env-logname".to_string()),
            || Some("probe-name".to_string()),
        );
        assert_eq!(
            resolved,
            Some(("env-logname".to_string(), "env-logname".to_string())),
            "USER missing ⇒ LOGNAME wins, and it wins over the probe"
        );
    }

    #[test]
    fn identity_falls_back_to_the_probe_on_a_stripped_environment() {
        let resolved = resolve_user_identity(|_| None, || Some("probe-name".to_string()));
        assert_eq!(
            resolved,
            Some(("probe-name".to_string(), "probe-name".to_string())),
            "a GUI launch agent strips the environment; the probe is what keeps `USER` set"
        );
    }

    #[test]
    fn a_blank_or_failed_identity_resolves_to_nothing() {
        // Whitespace-only host values and a failed probe must not produce
        // `USER=""` — an empty identity is worse than none for a tool that
        // probes it.
        assert_eq!(
            resolve_user_identity(|_| Some("   ".to_string()), || None),
            None
        );
        assert_eq!(
            resolve_user_identity(|_| Some(String::new()), || Some(String::new())),
            None
        );
    }
}
