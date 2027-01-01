//! Legacy-key tolerance for the operator's config file.
//!
//! The contract, in order of importance:
//!
//! 1. **A boot never breaks on a key this codebase retired.** The loader
//!    lifts registered retired keys out of the document before strict
//!    deserialization — in memory, with a warning, and without writing the
//!    file. Close, rebuild, relaunch: the config that worked yesterday
//!    works today.
//! 2. **Operator values are never deleted.** `config migrate` parks retired
//!    keys under `[legacy]` with a comment naming the retirement, instead of
//!    removing them; a renamed key's VALUE is carried to its new location.
//!    `--prune-legacy` is the explicit cleanup lever.
//! 3. **The strict fail stays for keys we never knew.** A typo is still a
//!    hard error — tolerance is exactly as wide as this registry.
//!
//! Retiring a key therefore means: add a [`RetiredKey`] entry here (with
//! `moves_to` for renames), and a test asserting the old file still boots
//! and that `migrate` parks it. Removing a registry entry re-breaks every
//! config that still carries the key — do not.

use toml_edit::{DocumentMut, Item, TableLike};

/// One retired schema key and what happens to it.
pub struct RetiredKey {
    /// Path from the document root, e.g. `["agent", "loop", "max_turns"]`.
    pub path: &'static [&'static str],
    /// Why it retired / where the behavior went. Rendered as the comment
    /// over the parked key and in the tolerance warning — key names only,
    /// never config values.
    pub note: &'static str,
    /// When the key is a rename (not just a removal), the new location: the
    /// old value is written there so the operator's setting survives.
    /// `None` means the key is dead — nothing consumed it at retirement.
    pub moves_to: Option<&'static [&'static str]>,
}

/// Keys this codebase has retired, most recent last. Append-only by
/// contract: an entry may never be removed, because any operator config can
/// still carry its key.
pub const RETIRED_CONFIG_KEYS: &[RetiredKey] = &[
    RetiredKey {
        path: &["self_improvement"],
        note: "section retired; no runtime feature ever read it",
        moves_to: None,
    },
    RetiredKey {
        path: &["grug_agents", "default_roster"],
        note: "never wired; roster resolution is the session override, else all Small Brains",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "leaked_markup_recovery"],
        note: "master switch removed; recovery is the serving provider profile's \
               `recover_leaked_tool_calls` opt-in (desktop provider form or the \
               profile block in config.toml)",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "tool_search"],
        note: "flag removed with the tool_search admission loop; domain tools \
               admit by keyword match or the persisted `oxagent.domain_tools` stamp",
        moves_to: None,
    },
    RetiredKey {
        path: &["security", "allow_audio_commands"],
        note: "the host-audio deny was reverted; command gating is the command \
               policy plus approvals, and the desktop mute stays",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "phase_gate_turns"],
        note: "the start-of-run phase gate was removed; plan mode keeps its own \
               read-only predicates",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "cache_priming"],
        note: "removed in the agent-loop prune; nothing reads it",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "cache_priming_idle_minutes"],
        note: "removed in the agent-loop prune; nothing reads it",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "parallel_tool_calls"],
        note: "removed in the agent-loop prune; nothing reads it",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "budget_awareness_threshold"],
        note: "removed in the agent-loop prune; nothing reads it",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "persona_file"],
        note: "persona selection moved to the `[agent.loop] persona` key \
               (desktop persona picker)",
        moves_to: None,
    },
    RetiredKey {
        path: &["lsp"],
        note: "section removed with the LSP crate and tool",
        moves_to: None,
    },
    RetiredKey {
        path: &["pty"],
        note: "section removed with the agent PTY feature; the desktop Terminal \
               is a native Tauri PTY and never used it",
        moves_to: None,
    },
    RetiredKey {
        path: &["gateway", "auth", "model_catalog_refresh_seconds"],
        note: "dead knob: no catalog-refresh timer exists anywhere in the runtime \
               (its old seat also covered gateway.runtime)",
        moves_to: None,
    },
    RetiredKey {
        path: &["gateway", "runtime", "model_catalog_refresh_seconds"],
        note: "dead knob: no catalog-refresh timer exists anywhere in the runtime \
               (its old seat also covered gateway.auth)",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "swarm"],
        note: "double-gate collapsed; the single switch is `[swarm] enabled`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "consult"],
        note: "double-gate collapsed; the single switch is `[consult] enabled`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "brain_router"],
        note: "double-gate collapsed; the single switch is `[brain_router] enabled`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "web_search"],
        note: "double-gate collapsed; the single switch is `[web_search] enabled`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "benchmark_query"],
        note: "double-gate collapsed; the single switch is `[benchmark_query] enabled`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "benchmark_control"],
        note: "double-gate collapsed; the single switch is `[benchmark_control] enabled`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "mcp"],
        note: "double-gate collapsed; the single switch is `[mcp] enabled`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "lsp"],
        note: "double-gate collapsed and then the whole LSP surface was removed",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "pty"],
        note: "double-gate collapsed and then the whole PTY surface was removed",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "view_image"],
        note: "double-gate collapsed; the capability is always on",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "checkpoints"],
        note: "double-gate collapsed; the single switch is `[agent.loop] checkpoint_tools`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "project_memory"],
        note: "double-gate collapsed; the single switch is `[agent.loop] project_memory`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "repo_map"],
        note: "double-gate collapsed; the single switch is `[agent.loop] repo_map`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "auto_lint"],
        note: "double-gate collapsed; the single switch is `[agent.loop] auto_lint`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "post_run_hook"],
        note: "double-gate collapsed; the single switch is `[agent.loop] post_run_hook`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "recall"],
        note: "double-gate collapsed; the single switch is `[agent.loop] recall_tool`",
        moves_to: None,
    },
    RetiredKey {
        path: &["features", "summarize"],
        note: "double-gate collapsed; the single switch is `[agent.loop] summarize_tool`",
        moves_to: None,
    },
    RetiredKey {
        path: &["swarm", "max_turn_seconds"],
        note: "delegated Grug runs no longer have a wall-clock limit",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "allow_tools_on_image_turns"],
        note: "not a config-file knob: interactive runs always keep the tool \
               surface on image turns; a scored benchmark task opts out through \
               its own persisted per-task column (desktop benchmark editor)",
        moves_to: None,
    },
    RetiredKey {
        path: &["multi_agent", "routing"],
        note: "the default-chat auto heuristic folded its `enabled` and \
               `prefer_local` knobs into `[brain_router]`, leaving one routing \
               surface",
        moves_to: None,
    },
    RetiredKey {
        path: &["agent", "loop", "cache_control_breakpoints"],
        note: "supported transports manage prompt caching without explicit breakpoints",
        moves_to: None,
    },
];

/// A retired key lifted out of a document: its dotted name (the parked key
/// under `[legacy]`), the removed item, and the registry note.
pub struct RetiredEntry {
    pub dotted: String,
    pub item: Item,
    pub note: &'static str,
}

/// Lift every registered retired key out of `document`, applying `moves_to`
/// value carry-forward. Registry-injectable so tests can exercise renames
/// without touching the production const.
pub fn relocate_with(document: &mut DocumentMut, registry: &[RetiredKey]) -> Vec<RetiredEntry> {
    let root = document.as_table_mut();
    let mut entries = Vec::new();
    for key in registry {
        let Some(item) = take_path(root, key.path) else {
            continue;
        };
        if let Some(target) = key.moves_to {
            set_path(root, target, item.clone());
        }
        entries.push(RetiredEntry {
            dotted: key.path.join("."),
            item,
            note: key.note,
        });
    }
    retire_provider_values(root, &mut entries);
    entries
}

// Provider ids are dynamic. Only retire the two exact enum values, never a
// similarly named option, unknown dialect, or a key under request_options.
fn retire_provider_values(root: &mut dyn TableLike, entries: &mut Vec<RetiredEntry>) {
    let Some(multi) = root
        .get_mut("multi_agent")
        .and_then(Item::as_table_like_mut)
    else {
        return;
    };
    for kind in ["connections", "agents"] {
        let Some(rows) = multi.get_mut(kind).and_then(Item::as_table_like_mut) else {
            continue;
        };
        for (id, row) in rows.iter_mut() {
            let (target, suffix) = if kind == "agents" {
                (row.get_mut("provider"), ".provider")
            } else {
                (Some(row), "")
            };
            let Some(provider) = target.and_then(Item::as_table_like_mut) else {
                continue;
            };
            let prefix = format!(
                "multi_agent.{kind}.{}{suffix}",
                toml_edit::Key::new(id.get())
            );
            retire_transport(provider, &prefix, entries);
        }
    }
}

fn retire_transport(provider: &mut dyn TableLike, prefix: &str, entries: &mut Vec<RetiredEntry>) {
    for (key, value, note) in [
        (
            "api_mode",
            "messages",
            "transport disabled; select a supported provider before use",
        ),
        (
            "thinking_style",
            "messages_budget",
            "retired thinking style; inherit the provider default",
        ),
    ] {
        if provider.get(key).and_then(Item::as_str) != Some(value) {
            continue;
        }
        if let Some(item) = provider.remove(key) {
            if key == "api_mode" {
                provider.insert(key, toml_edit::value("disabled"));
            }
            entries.push(RetiredEntry {
                dotted: format!("{prefix}.{key}"),
                item,
                note,
            });
        }
    }
}

/// The production-registry lift used by both the loader (warn + drop) and
/// `config migrate` (park under `[legacy]`).
pub fn relocate(document: &mut DocumentMut) -> Vec<RetiredEntry> {
    relocate_with(document, RETIRED_CONFIG_KEYS)
}

/// Insert parked entries under the document's `[legacy]` table, each with a
/// comment naming the retirement. Key names only — values ride inside the
/// moved item, never into the comment.
pub fn park(document: &mut DocumentMut, entries: &[RetiredEntry]) {
    if entries.is_empty() {
        return;
    }
    if !document.contains_table("legacy") {
        document.insert("legacy", toml_edit::table());
    }
    let Some(legacy) = document["legacy"].as_table_mut() else {
        return;
    };
    for entry in entries {
        let mut item = entry.item.clone();
        // A value's decor prefix renders BETWEEN `=` and the value (invalid
        // TOML if it holds a comment), so values carry the note as a suffix
        // while tables take it as the prefix over their header.
        let note = format!("legacy (retired): {}", entry.note);
        if let Some(value) = item.as_value_mut() {
            value.decor_mut().set_suffix(format!(" # {note}"));
        } else if let Some(table) = item.as_table_mut() {
            table.decor_mut().set_prefix(format!("# {note}\n"));
        }
        legacy.insert(entry.dotted.as_str(), item);
    }
}

/// Names of the entries already parked under the document's `[legacy]`
/// table — the read-only surface for warnings and receipts. Absent section
/// means nothing parked.
pub fn parked_names(document: &DocumentMut) -> Vec<String> {
    document
        .get("legacy")
        .and_then(|item| item.as_table())
        .map(|legacy| legacy.iter().map(|(key, _)| key.to_owned()).collect())
        .unwrap_or_default()
}

fn take_path(table: &mut dyn TableLike, path: &[&str]) -> Option<Item> {
    let (head, tail) = path.split_first()?;
    if tail.is_empty() {
        return table.remove(head);
    }
    table
        .get_mut(head)?
        .as_table_like_mut()
        .and_then(|nested| take_path(nested, tail))
}

fn set_path(table: &mut dyn TableLike, path: &[&str], item: Item) {
    let Some((head, tail)) = path.split_first() else {
        return;
    };
    if tail.is_empty() {
        table.insert(head, item);
        return;
    }
    // Create (or replace a non-table occupant of) the intermediate slot, so
    // a registry path is always writable even if the schema moved around it.
    if !table
        .get(head)
        .is_some_and(|existing| existing.is_table_like())
    {
        table.insert(head, toml_edit::table());
    }
    if let Some(nested) = table.get_mut(head).and_then(|i| i.as_table_like_mut()) {
        set_path(nested, tail, item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(content: &str) -> DocumentMut {
        content.parse().expect("fixture is valid TOML")
    }

    fn full_default_doc() -> DocumentMut {
        doc(&toml::to_string(&crate::Config::default()).expect("default config serializes"))
    }

    #[test]
    fn registered_keys_are_lifted_and_names_collected() {
        let mut document = full_default_doc();
        let mut roster = toml_edit::Array::new();
        roster.push("m");
        document["grug_agents"]["default_roster"] = toml_edit::value(roster);
        document.insert("self_improvement", toml_edit::table());
        let entries = relocate(&mut document);
        assert_eq!(
            entries
                .iter()
                .map(|e| e.dotted.as_str())
                .collect::<Vec<_>>(),
            vec!["self_improvement", "grug_agents.default_roster"]
        );
        assert!(document.get("self_improvement").is_none());
        let grug_agents = document
            .get("grug_agents")
            .and_then(|i| i.as_table())
            .unwrap();
        assert!(grug_agents.get("default_roster").is_none());
    }

    #[test]
    fn parking_lands_under_legacy_with_comment_and_still_parses() {
        let mut document = full_default_doc();
        document.insert("self_improvement", toml_edit::table());
        let entries = relocate(&mut document);
        park(&mut document, &entries);
        let text = document.to_string();
        assert!(text.contains("[legacy]"));
        assert!(text.contains("# legacy (retired):"));
        // The parked form must deserialize against the schema — `legacy`
        // absorbs it, and no unknown fields remain.
        let parsed: crate::Config = toml::from_str(&text).expect("parked form parses");
        assert!(parsed.legacy.contains_key("self_improvement"));
        assert_eq!(parked_names(&document), vec!["self_improvement"]);
    }

    #[test]
    fn moves_to_carries_the_value_forward() {
        let registry = [RetiredKey {
            path: &["agent", "loop", "max_turns_old"],
            note: "test rename",
            moves_to: Some(&["agent", "loop", "max_turns"]),
        }];
        let mut document = full_default_doc();
        document["agent"]["loop"]["max_turns_old"] = toml_edit::value(7_i64);
        let entries = relocate_with(&mut document, &registry);
        assert_eq!(entries.len(), 1);
        let parsed: crate::Config =
            toml::from_str(&document.to_string()).expect("moved value parses");
        assert_eq!(parsed.agent.loop_config.max_turns, 7);
    }

    #[test]
    fn unregistered_unknown_keys_are_never_touched() {
        let mut document = doc("[totally_unknown]\nkey = 1\n");
        assert!(relocate(&mut document).is_empty());
        assert!(document.get("totally_unknown").is_some());
    }

    #[test]
    fn a_removed_features_tool_search_key_boots_and_parks() {
        // The tool-surface trim removed the `[features] tool_search` flag;
        // a config that still carries it must boot with a warning instead
        // of dying to `unknown field \`tool_search\`` (nine such boot
        // failures in the mined shell.log window).
        let mut document = full_default_doc();
        document["features"]["tool_search"] = toml_edit::value(true);
        let entries = relocate(&mut document);
        park(&mut document, &entries);
        let text = document.to_string();
        let parsed: crate::Config = toml::from_str(&text).expect("the config boots");
        assert!(parsed.legacy.contains_key("features.tool_search"));
        assert_eq!(parked_names(&document), vec!["features.tool_search"]);
    }

    #[test]
    fn old_swarm_deadline_loads_and_migrates_without_reaching_the_schema() {
        let mut document = full_default_doc();
        document["agent"]["loop"]["max_turn_seconds"] = toml_edit::value(900);
        document["swarm"]["max_turn_seconds"] = toml_edit::value(900);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        let original = document.to_string();
        std::fs::write(&path, &original).unwrap();
        let config = crate::Config::load_from_path(&path).expect("existing config must boot");
        assert_eq!(config.agent.loop_config.max_turn_seconds, Some(900));
        assert_eq!(std::fs::read_to_string(path).unwrap(), original);

        let entries = relocate(&mut document);
        park(&mut document, &entries);
        assert_eq!(parked_names(&document), vec!["swarm.max_turn_seconds"]);
        assert_eq!(
            document["legacy"]["swarm.max_turn_seconds"].as_integer(),
            Some(900)
        );
    }

    #[test]
    fn retired_multi_agent_routing_table_boots_and_unknown_keys_still_fail() {
        // A legacy profile may still carry the removed [multi_agent.routing]
        // table. It must lift with a retirement warning instead of dying to
        // `unknown field `routing``; an unknown sibling stays a hard error.
        let mut document = full_default_doc();
        document["multi_agent"]["routing"] = toml_edit::table();
        document["multi_agent"]["routing"]["enabled"] = toml_edit::value(true);
        document["multi_agent"]["routing"]["prefer_local"] = toml_edit::value(false);
        let original = document.to_string();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        std::fs::write(&path, &original).unwrap();

        crate::Config::load_from_path(&path).expect("legacy profile boots");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let preflight =
            crate::preflight::check_config(&path).expect("config check tolerates the retired key");
        assert!(preflight
            .warnings
            .iter()
            .any(|warning| warning.contains("multi_agent.routing")));
        let entries = relocate(&mut document);
        assert_eq!(
            entries
                .iter()
                .map(|e| e.dotted.as_str())
                .collect::<Vec<_>>(),
            vec!["multi_agent.routing"]
        );
        park(&mut document, &entries);
        // The parked form must still parse and keep the value under [legacy].
        let parked: crate::Config =
            toml::from_str(&document.to_string()).expect("parked form parses");
        assert!(parked.legacy.contains_key("multi_agent.routing"));
        assert_eq!(parked_names(&document), vec!["multi_agent.routing"]);

        let mut typo = doc(&original);
        typo["multi_agent"]["routeing"] = toml_edit::value(true);
        let error =
            crate::Config::parse_text(&typo.to_string(), std::path::Path::new("config.toml"))
                .expect_err("an unregistered typo must still be rejected");
        assert!(error.to_string().contains("routeing"));
    }

    #[test]
    fn every_swept_retired_key_lifts_parks_and_parses() {
        // The registry sweep: every key
        // the schema lost must lift, park under [legacy], and leave a
        // strictly-parseable document — the boot-tolerance contract, one
        // row per swept key.
        let swept: &[&[&str]] = &[
            &["features", "tool_search"],
            &["security", "allow_audio_commands"],
            &["agent", "loop", "phase_gate_turns"],
            &["agent", "loop", "cache_priming"],
            &["agent", "loop", "cache_control_breakpoints"],
            &["agent", "loop", "cache_priming_idle_minutes"],
            &["agent", "loop", "parallel_tool_calls"],
            &["agent", "loop", "budget_awareness_threshold"],
            &["agent", "loop", "persona_file"],
            &["lsp"],
            &["pty"],
            &["gateway", "auth", "model_catalog_refresh_seconds"],
            &["gateway", "runtime", "model_catalog_refresh_seconds"],
            &["features", "swarm"],
            &["features", "consult"],
            &["features", "brain_router"],
            &["features", "web_search"],
            &["features", "benchmark_query"],
            &["features", "benchmark_control"],
            &["features", "mcp"],
            &["features", "lsp"],
            &["features", "pty"],
            &["features", "view_image"],
            &["features", "checkpoints"],
            &["features", "project_memory"],
            &["features", "repo_map"],
            &["features", "auto_lint"],
            &["features", "post_run_hook"],
            &["features", "recall"],
            &["features", "summarize"],
            &["agent", "allow_tools_on_image_turns"],
            &["multi_agent", "routing"],
        ];
        for path in swept {
            let mut document = full_default_doc();
            set_path(document.as_table_mut(), path, toml_edit::value(true));
            let dotted = path.join(".");
            let lifted = relocate(&mut document);
            assert!(
                lifted.iter().any(|entry| entry.dotted == dotted),
                "{dotted} must be lifted by the registry"
            );
            park(&mut document, &lifted);
            let parsed: crate::Config = toml::from_str(&document.to_string())
                .unwrap_or_else(|error| panic!("{dotted} must boot after lift+park, got {error}"));
            assert!(
                parsed.legacy.contains_key(&dotted),
                "{dotted} must park under [legacy]"
            );
        }
    }
}
