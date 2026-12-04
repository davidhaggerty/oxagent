//! Request-prefix fingerprinting — the production twin of the byte-identity
//! tests. The byte-identity suite pins prefix stability at build time; this
//! module observes it at run time: before every provider call the runner
//! fingerprints the assembled request sections (system message, tools array,
//! history) and compares against the previous iteration. Any change beyond a
//! pure append — the one shape that preserves the provider's cached prefix —
//! emits a durable `oxloop.prefix.changed` event naming the section that
//! moved. That turns "hit rate fell" into "the tools section changed at turn
//! 7": attributable, queryable from `agent_run_events`, and cheap (the
//! messages were already being serialized for the wire; this hashes the same
//! bytes).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use llm_providers::{ChatMessage, ToolSchema};

/// Section hashes for one provider request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrefixFingerprint {
    system: u64,
    tools: u64,
    messages: Vec<u64>,
    /// Length of the opening region: the leading run of system-role messages
    /// (base system prompt, autonomy line, summary, session/workspace briefs,
    /// tool contract) before the first history message. Everything in it
    /// rides pre-history, so a change to any of it re-bills every cached
    /// token below — the run-start id must key on the whole block, not just
    /// the first message (the flappy-synthwave postmortem's unattributed
    /// opening regression was a brief change, which a first-message-only id
    /// cannot see). Post-history system messages (the workspace_state /
    /// Session State tails) sit after history entries and are never in the
    /// leading run, so the volatile tail cannot move the id. A NEW
    /// pre-history section must ride this run: a section that lands after
    /// history loses the run-start attribution (pinned by
    /// `the_opening_is_the_leading_system_run_and_nothing_later_joins_it`).
    opening_len: usize,
}

/// Where a request prefix changed relative to the previous iteration, in wire
/// order (system → tools → messages). Pure appends produce `None` — that is
/// the only shape the provider's prefix cache survives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrefixChange {
    /// The leading system message changed.
    System,
    /// The wire `tools` array changed.
    Tools,
    /// An existing history message was rewritten in place.
    MessageEdited { index: usize },
    /// History got shorter — the compaction/overflow-rebuild shape. Expected
    /// when a checkpoint is served, but each occurrence still re-bills the
    /// whole prefix, so it is worth counting.
    HistoryShrunk { from: usize, to: usize },
}

impl PrefixFingerprint {
    pub(crate) fn of(messages: &[ChatMessage], tools: &[ToolSchema]) -> Self {
        let system = messages
            .first()
            .filter(|m| m.role == "system")
            .map(hash_serialized)
            .unwrap_or(0);
        let opening_len = messages
            .iter()
            .position(|m| m.role != "system")
            .unwrap_or(messages.len());
        let messages = messages.iter().map(hash_serialized).collect();
        // Fold per-schema hashes so the tools section is one comparable value
        // without allocating a serialized copy of the whole array.
        let mut tools_hasher = DefaultHasher::new();
        tools.iter().for_each(|t| hash_into(t, &mut tools_hasher));
        Self {
            system,
            tools: tools_hasher.finish(),
            messages,
            opening_len,
        }
    }

    /// Number of fingerprinted history messages in this request.
    pub(crate) fn messages_len(&self) -> usize {
        self.messages.len()
    }

    /// The run-start prefix id: a hash of the system + tools sections and the
    /// whole leading system block (briefs, summary, autonomy line — see
    /// `opening_len`) — the shape the provider must match to serve a warm
    /// prefix from a *previous* run. Emitted once per run so cross-run cold
    /// starts (same id, different run ⇒ provider cache eviction/expiry, not
    /// prefix churn) are attributable; the within-run diff machinery cannot
    /// see them.
    pub(crate) fn run_start_id(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.system.hash(&mut hasher);
        self.tools.hash(&mut hasher);
        for hash in &self.messages[..self.opening_len] {
            hash.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Component ids for cross-run drift attribution: when the run-start id
    /// moves, these say WHICH section moved (system message, tools array, or
    /// the opening block's history entries) instead of leaving the drift a
    /// dead end.
    pub(crate) fn system_id(&self) -> u64 {
        self.system
    }

    pub(crate) fn tools_id(&self) -> u64 {
        self.tools
    }

    pub(crate) fn opening_id(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        for hash in &self.messages[..self.opening_len] {
            hash.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// Classify the first divergence from `previous`. `None` when this
    /// request's prefix is the previous prefix plus appends only.
    pub(crate) fn diff(&self, previous: &Self) -> Option<PrefixChange> {
        if self.system != previous.system {
            return Some(PrefixChange::System);
        }
        if self.tools != previous.tools {
            return Some(PrefixChange::Tools);
        }
        // Shrink dominates any content diff: a shorter history means the
        // compaction/window rebuild shape, and that is the load-bearing fact
        // for attributing the re-bill (the summary slot is also a rewrite,
        // but "edited at index N" would misread it as a localized change).
        if self.messages.len() < previous.messages.len() {
            return Some(PrefixChange::HistoryShrunk {
                from: previous.messages.len(),
                to: self.messages.len(),
            });
        }
        for (index, (was, now)) in previous.messages.iter().zip(&self.messages).enumerate() {
            if was != now {
                return Some(PrefixChange::MessageEdited { index });
            }
        }
        None
    }
}

/// One run's opening-prefix observation, as persisted in the durable
/// `oxloop.prefix.start` event payload and read back by the next run of the
/// same session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PrefixStart {
    pub(crate) prefix_id: u64,
    pub(crate) message_count: usize,
    /// Component ids for drift attribution — `None` on payloads written
    /// before the fields existed (older binaries); the cross-run check then
    /// reports an unattributed move exactly as before.
    pub(crate) system_id: Option<u64>,
    pub(crate) tools_id: Option<u64>,
    pub(crate) opening_id: Option<u64>,
}

impl PrefixStart {
    pub(crate) fn of(fingerprint: &PrefixFingerprint) -> Self {
        Self {
            prefix_id: fingerprint.run_start_id(),
            message_count: fingerprint.messages_len(),
            system_id: Some(fingerprint.system_id()),
            tools_id: Some(fingerprint.tools_id()),
            opening_id: Some(fingerprint.opening_id()),
        }
    }

    /// Parse the payload this module wrote into a `oxloop.prefix.start`
    /// event. `None` when the payload predates the fingerprint feature or is
    /// malformed — the cross-run check simply stays silent for that session.
    pub(crate) fn from_payload(payload: &serde_json::Value) -> Option<Self> {
        Some(Self {
            prefix_id: payload.get("prefix_id")?.as_u64()?,
            message_count: payload.get("message_count")?.as_u64()? as usize,
            system_id: payload.get("system_id").and_then(|v| v.as_u64()),
            tools_id: payload.get("tools_id").and_then(|v| v.as_u64()),
            opening_id: payload.get("opening_id").and_then(|v| v.as_u64()),
        })
    }

    pub(crate) fn to_payload(self) -> serde_json::Value {
        serde_json::json!({
            "prefix_id": self.prefix_id,
            "message_count": self.message_count,
            "system_id": self.system_id,
            "tools_id": self.tools_id,
            "opening_id": self.opening_id,
        })
    }
}

/// The note the `oxloop.prefix.cross_run` event carries for this drift. It is a
/// durable, queryable claim about money, so it states the *measured* cost: the
/// new run re-bills the opening prefix once and then re-caches it, which across
/// 30 days of sessions moved the cache share by 0.4 points (97.9 % with the
/// drift against 98.3 % without). The note must not claim every request
/// re-bills from the top: that claim sends readers looking for a
/// billing spike the aggregates do not show.
pub(crate) const OPENING_MOVED_NOTE: &str = "system/tools/first message moved \
     between runs; this run re-bills the opening prefix once and then re-caches \
     it, so the cost is one prefix rather than the whole conversation";

/// Cross-run drift: what this run's opening prefix implies about the cached
/// prefix the previous run of the session left behind. `None` — identical
/// opening id with a grown history — is the only cross-run shape the
/// provider's cache survives; the within-run machinery cannot see these
/// because `previous_prefix` starts `None` on every run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CrossRunDrift {
    /// The opening shape (system + tools + first history message) moved
    /// between runs — a per-session override flip, a config reload, a brief
    /// change. The new run re-bills the opening prefix once and then re-caches
    /// it (see [`OPENING_MOVED_NOTE`] for the measured cost).
    /// `moved` names the sections that differ (system / tools / opening)
    /// when both payloads carry component ids; empty on pre-attribution
    /// payloads.
    OpeningMoved { moved: Vec<&'static str> },
    /// This run opens with FEWER compiled messages than the previous run
    /// started with — history was shed between runs. Expected after an
    /// operator compaction or a served checkpoint; unexplained elsewhere
    /// (the flappy-synthwave postmortem's unattributed 32,946 → 26,801
    /// opening-prompt regression was exactly this shape, invisible to the
    /// within-run diff).
    HistoryShrunk { from: usize, to: usize },
}

pub(crate) fn cross_run_drift(
    previous: PrefixStart,
    current: PrefixStart,
) -> Option<CrossRunDrift> {
    if current.prefix_id != previous.prefix_id {
        // Attribute the move when both payloads carry component ids: the
        // section (system / tools / opening) whose id differs is what moved.
        let mut moved = Vec::new();
        if previous.system_id.is_some() && current.system_id.is_some() {
            if previous.system_id != current.system_id {
                moved.push("system");
            }
            if previous.tools_id != current.tools_id {
                moved.push("tools");
            }
            if previous.opening_id != current.opening_id {
                moved.push("opening");
            }
        }
        return Some(CrossRunDrift::OpeningMoved { moved });
    }
    if current.message_count < previous.message_count {
        return Some(CrossRunDrift::HistoryShrunk {
            from: previous.message_count,
            to: current.message_count,
        });
    }
    None
}

fn hash_serialized<T: serde::Serialize>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_into(value, &mut hasher);
    hasher.finish()
}

fn hash_into<T: serde::Serialize>(value: &T, hasher: &mut DefaultHasher) {
    // Serialization errors are impossible for these in-memory types; on the
    // off chance one occurs, fall back to hashing the unit shape so the
    // fingerprint stays stable rather than poisoning the comparison.
    //
    // The bytes land in one reusable buffer (capacity grows once, then the
    // allocation is reused across every message of every iteration) instead
    // of a fresh Vec per message. The hash inputs are identical to a
    // fresh-allocation `to_vec` — same bytes, same length prefix.
    THREAD_LOCAL_SERIALIZATION_BUFFER.with(|cell| {
        let mut buffer = cell.borrow_mut();
        buffer.clear();
        match serde_json::to_writer(&mut *buffer, value) {
            Ok(()) => buffer.as_slice().hash(hasher),
            Err(_) => 0_u8.hash(hasher),
        }
    });
}

thread_local! {
    static THREAD_LOCAL_SERIALIZATION_BUFFER: std::cell::RefCell<Vec<u8>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm_providers::MessageContent;

    fn text_message(role: &str, text: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content: MessageContent::Text(text.to_string()),
            tool_calls: None,
            tool_call_id: None,
            reasoning_content: None,
        }
    }

    fn tools(names: &[&str]) -> Vec<ToolSchema> {
        names
            .iter()
            .map(|name| ToolSchema {
                name: name.to_string(),
                description: "d".to_string(),
                parameters: std::sync::Arc::new(serde_json::json!({
                    "type": "object",
                    "properties": {}
                })),
            })
            .collect()
    }

    #[test]
    fn the_opening_is_the_leading_system_run_and_nothing_later_joins_it() {
        // `opening_len` is a positional convention: the leading run of
        // system-role messages before the first history message. Every
        // pre-history section — base prompt, autonomy line, summary,
        // session/workspace briefs, tool contract — must ride that run; a
        // pre-history section that lands after history silently leaves the
        // run-start attribution. Pin the boundary in both directions so a
        // new section cannot drift in unnoticed.
        let opening = |summary: &str| {
            vec![
                text_message("system", "base prompt"),
                text_message("system", "autonomy line"),
                text_message("system", summary),
                text_message("system", "workspace brief"),
                text_message("system", "tool contract"),
            ]
        };
        let base = PrefixFingerprint::of(&opening("summary v1"), &tools(&["read"]));
        assert_eq!(base.opening_len, 5, "the whole leading run is the opening");
        assert_eq!(base.messages_len(), 5);

        // Any opening member moving re-keys the run-start id.
        let moved = PrefixFingerprint::of(&opening("summary v2"), &tools(&["read"]));
        assert_eq!(moved.opening_len, 5);
        assert_ne!(moved.run_start_id(), base.run_start_id());

        // History appended after the run joins the message list but never
        // the opening — including a later system message (a mid-run nudge).
        let mut grown = opening("summary v1");
        grown.push(text_message("user", "hi"));
        grown.push(text_message("assistant", "hello"));
        grown.push(text_message("system", "NUDGE: break the pattern"));
        let appended = PrefixFingerprint::of(&grown, &tools(&["read"]));
        assert_eq!(appended.opening_len, 5, "post-history messages never join");
        assert_eq!(appended.run_start_id(), base.run_start_id());
    }

    #[test]
    fn a_lifted_midrun_nudge_reads_as_a_pure_append_here() {
        // The fingerprint hashes the PRE-PROVIDER ChatMessage list: a nudge
        // pushed mid-conversation as a system message after history is a
        // pure append, so `diff` is None — the cache-safe shape at this
        // layer. On the Anthropic-shaped `messages` wire and the
        // subscription Responses route the builder lifts every system
        // message into the top-level system/instructions
        // (`llm-providers::openai`), so the provider DOES see a
        // system-block change and re-bills the prefix — a re-bill this
        // mode-agnostic fingerprint cannot attribute. Pinned as a knowing
        // divergence; wire-mode-aware attribution is a separate concern.
        let base = PrefixFingerprint::of(
            &[text_message("system", "sys"), text_message("user", "hi")],
            &tools(&["read"]),
        );
        let nudged = PrefixFingerprint::of(
            &[
                text_message("system", "sys"),
                text_message("user", "hi"),
                text_message("system", "NUDGE: break the pattern"),
            ],
            &tools(&["read"]),
        );
        assert_eq!(
            nudged.diff(&base),
            None,
            "mid-run nudges read as pure appends at the ChatMessage layer"
        );
        // The nudge lands outside the opening run, so the run-start id is
        // untouched too — the same blind spot at the cross-run layer.
        assert_eq!(nudged.run_start_id(), base.run_start_id());
    }

    #[test]
    fn pure_appends_are_healthy_and_produce_no_change() {
        let base_msgs = vec![text_message("system", "sys"), text_message("user", "hi")];
        let base = PrefixFingerprint::of(&base_msgs, &tools(&["read"]));
        let grown_msgs = vec![
            text_message("system", "sys"),
            text_message("user", "hi"),
            text_message("assistant", "hello"),
        ];
        let grown = PrefixFingerprint::of(&grown_msgs, &tools(&["read"]));
        assert_eq!(grown.diff(&base), None);
    }

    #[test]
    fn a_system_message_rewrite_is_classified_as_system() {
        let base = PrefixFingerprint::of(
            &[text_message("system", "sys"), text_message("user", "hi")],
            &tools(&["read"]),
        );
        let changed = PrefixFingerprint::of(
            &[text_message("system", "sys v2"), text_message("user", "hi")],
            &tools(&["read"]),
        );
        assert_eq!(changed.diff(&base), Some(PrefixChange::System));
    }

    #[test]
    fn a_tools_change_is_classified_as_tools() {
        let base = PrefixFingerprint::of(
            &[text_message("system", "sys"), text_message("user", "hi")],
            &tools(&["read"]),
        );
        let changed = PrefixFingerprint::of(
            &[text_message("system", "sys"), text_message("user", "hi")],
            &tools(&["read", "write"]),
        );
        assert_eq!(changed.diff(&base), Some(PrefixChange::Tools));
    }

    #[test]
    fn a_frozen_surface_hashes_identically_across_iterations() {
        // `stable_tool_surface` re-uses the run-start surface on every
        // iteration, so the tools section must hash to the same value each
        // time: a hash that moved per call would report `PrefixChange::Tools`
        // for a surface that never changed, and every run would chase a
        // phantom cache miss.
        let msgs = vec![text_message("system", "sys"), text_message("user", "hi")];
        let surface = tools(&["read", "grep", "edit"]);
        let first = PrefixFingerprint::of(&msgs, &surface);
        let second = PrefixFingerprint::of(&msgs, &surface);
        assert_eq!(first.tools_id(), second.tools_id());
        assert_eq!(second.diff(&first), None);
        assert_eq!(first.run_start_id(), second.run_start_id());
    }

    #[test]
    fn a_separately_built_equal_surface_hashes_identically() {
        // Two per-agent rebuilds from the same config must agree, or a scoped
        // rebuild (temperature / reasoning-effort override) would read as a
        // wire change on a surface that is byte-identical.
        let msgs = vec![text_message("system", "sys")];
        let original = PrefixFingerprint::of(&msgs, &tools(&["read", "grep", "edit"]));
        let rebuilt = PrefixFingerprint::of(&msgs, &tools(&["read", "grep", "edit"]));
        assert_eq!(rebuilt.tools_id(), original.tools_id());
        assert_eq!(rebuilt.diff(&original), None);
    }

    #[test]
    fn a_reordered_surface_moves_the_tools_hash() {
        // Order is part of the serialized bytes: a freeze that preserved the
        // set but not the order would still re-bill the cache from the tools
        // section onward, so the hash has to see the permutation.
        let msgs = vec![text_message("system", "sys")];
        let base = PrefixFingerprint::of(&msgs, &tools(&["read", "grep"]));
        let reordered = PrefixFingerprint::of(&msgs, &tools(&["grep", "read"]));
        assert_ne!(base.tools_id(), reordered.tools_id());
        assert_eq!(reordered.diff(&base), Some(PrefixChange::Tools));
    }

    #[test]
    fn a_pruned_tool_result_is_a_message_edit_not_a_shrink() {
        // The D1 prune relief rewrites a tool-result message in place: the
        // message count is unchanged and only that row's body got shorter. It
        // must classify as a localized edit at that index — reporting
        // `history_shrunk` would blame compaction for a re-bill compaction
        // never caused, and would hide which row actually moved.
        let before = PrefixFingerprint::of(
            &[
                text_message("system", "sys"),
                text_message("user", "hi"),
                text_message("tool", "0123456789"),
                text_message("assistant", "ok"),
            ],
            &tools(&["read"]),
        );
        let after = PrefixFingerprint::of(
            &[
                text_message("system", "sys"),
                text_message("user", "hi"),
                text_message("tool", "0123"),
                text_message("assistant", "ok"),
            ],
            &tools(&["read"]),
        );
        assert_eq!(after.messages_len(), before.messages_len());
        assert_eq!(
            after.diff(&before),
            Some(PrefixChange::MessageEdited { index: 2 })
        );
    }

    #[test]
    fn a_mid_history_rewrite_names_the_first_changed_index() {
        let base = PrefixFingerprint::of(
            &[
                text_message("system", "sys"),
                text_message("user", "q1"),
                text_message("assistant", "a1"),
                text_message("user", "q2"),
            ],
            &tools(&["read"]),
        );
        let changed = PrefixFingerprint::of(
            &[
                text_message("system", "sys"),
                text_message("user", "q1"),
                text_message("assistant", "a1 EDITED"),
                text_message("user", "q2"),
            ],
            &tools(&["read"]),
        );
        assert_eq!(
            changed.diff(&base),
            Some(PrefixChange::MessageEdited { index: 2 })
        );
    }

    #[test]
    fn a_shrinking_history_is_classified_as_history_shrunk() {
        let base = PrefixFingerprint::of(
            &[
                text_message("system", "sys"),
                text_message("user", "q1"),
                text_message("assistant", "a1"),
            ],
            &tools(&["read"]),
        );
        let compacted = PrefixFingerprint::of(
            &[
                text_message("system", "sys"),
                text_message("user", "summary of q1/a1"),
            ],
            &tools(&["read"]),
        );
        assert_eq!(
            compacted.diff(&base),
            Some(PrefixChange::HistoryShrunk { from: 3, to: 2 })
        );
    }

    #[test]
    fn equal_requests_hash_identically_regardless_of_construction_order() {
        let msgs = vec![text_message("system", "sys"), text_message("user", "hi")];
        let a = PrefixFingerprint::of(&msgs, &tools(&["read", "grep"]));
        let b = PrefixFingerprint::of(&msgs, &tools(&["read", "grep"]));
        assert_eq!(a, b);
    }

    #[test]
    fn run_start_id_is_stable_across_appends_and_moves_with_the_opening_prefix() {
        // Cross-run attribution only works if the id keys on the OPENING
        // prefix: later history (the part that differs run to run) must not
        // move it, while a system or tools rewrite must.
        let base = vec![text_message("system", "sys"), text_message("user", "hi")];
        let first = PrefixFingerprint::of(&base, &tools(&["read"]));
        let mut grown = base.clone();
        grown.push(text_message("assistant", "a longer reply"));
        grown.push(text_message("user", "follow-up"));
        let later = PrefixFingerprint::of(&grown, &tools(&["read"]));
        assert_eq!(
            first.run_start_id(),
            later.run_start_id(),
            "pure appends must not move the run-start id"
        );
        let resys = vec![text_message("system", "sys"), text_message("user", "hi")];
        let mut sys2 = resys.clone();
        sys2[0] = text_message("system", "changed");
        let rewritten = PrefixFingerprint::of(&sys2, &tools(&["read"]));
        assert_ne!(first.run_start_id(), rewritten.run_start_id());
        let retooled = PrefixFingerprint::of(&base, &tools(&["read", "grep"]));
        assert_ne!(first.run_start_id(), retooled.run_start_id());
    }

    #[test]
    fn run_start_id_keys_on_the_whole_leading_system_block_not_just_the_first_message() {
        // The session/workspace briefs ride pre-history as their own system
        // messages: a brief rewrite re-bills everything below it, so it must
        // move the run-start id — while a post-history tail message (also
        // system-role) must not.
        let base = vec![
            text_message("system", "sys"),
            text_message("system", "workspace brief v1"),
            text_message("user", "hi"),
        ];
        let first = PrefixFingerprint::of(&base, &tools(&["read"]));
        assert_eq!(
            first.run_start_id(),
            PrefixFingerprint::of(&base, &tools(&["read"])).run_start_id()
        );

        let mut brief_changed = base.clone();
        brief_changed[1] = text_message("system", "workspace brief v2");
        assert_ne!(
            first.run_start_id(),
            PrefixFingerprint::of(&brief_changed, &tools(&["read"])).run_start_id(),
            "a pre-history brief rewrite must move the run-start id"
        );

        let mut tail_grown = base.clone();
        tail_grown.push(text_message("assistant", "work done"));
        tail_grown.push(text_message("system", "workspace_state tail"));
        tail_grown.push(text_message("user", "next ask"));
        assert_eq!(
            first.run_start_id(),
            PrefixFingerprint::of(&tail_grown, &tools(&["read"])).run_start_id(),
            "history appends and the post-history tail must not move the id"
        );
    }

    // ── Cross-run drift (prefix.start payload round-trip + classification) ──

    #[test]
    fn prefix_start_payload_round_trips() {
        let base = vec![text_message("system", "sys"), text_message("user", "hi")];
        let observed = PrefixStart::of(&PrefixFingerprint::of(&base, &tools(&["read"])));
        let parsed = PrefixStart::from_payload(&observed.to_payload()).expect("parses");
        assert_eq!(parsed, observed);
    }

    #[test]
    fn prefix_start_ignores_foreign_or_malformed_payloads() {
        assert_eq!(PrefixStart::from_payload(&serde_json::json!({})), None);
        assert_eq!(
            PrefixStart::from_payload(&serde_json::json!({ "prefix_id": "not-a-number" })),
            None
        );
        assert_eq!(
            PrefixStart::from_payload(&serde_json::json!({ "message_count": 5 })),
            None
        );
    }

    #[test]
    fn opening_moved_note_states_the_measured_cost() {
        // The note rides a durable, queryable event, so its claim is the
        // product's own statement about the operator's bill. Measured over 30
        // days of sessions, runs carrying this drift cached 97.9 % of input
        // tokens against 98.3 % for runs without it — one re-billed prefix, not
        // every request. The note must keep saying that; a "re-bills from the
        // top" phrasing sends the next reader chasing an invoice the aggregates
        // do not show.
        assert!(
            OPENING_MOVED_NOTE.contains("once"),
            "the note must bound the cost to the one prefix: {OPENING_MOVED_NOTE}"
        );
        assert!(
            !OPENING_MOVED_NOTE.contains("every request"),
            "the note must not claim a per-request re-bill: {OPENING_MOVED_NOTE}"
        );
        assert!(
            OPENING_MOVED_NOTE.contains("moved between runs"),
            "the note must still name the cause: {OPENING_MOVED_NOTE}"
        );
    }

    #[test]
    fn cross_run_grown_history_with_stable_opening_is_healthy() {
        let previous = PrefixStart {
            prefix_id: 7,
            message_count: 12,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        let current = PrefixStart {
            prefix_id: 7,
            message_count: 19,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        assert_eq!(cross_run_drift(previous, current), None);
        // Identical counts (a run that shed nothing and appended nothing) are
        // also not drift — nothing moved, nothing shrank.
        assert_eq!(cross_run_drift(previous, previous), None);
    }

    #[test]
    fn cross_run_opening_move_names_the_moved_sections() {
        // Both payloads carry component ids: the mover is named, not just
        // "the opening moved" (gateway-audit P10 — 62 unattributed drift
        // events in a 14-day live window).
        let previous = PrefixStart {
            prefix_id: 7,
            message_count: 12,
            system_id: Some(100),
            tools_id: Some(200),
            opening_id: Some(300),
        };
        let tools_moved = PrefixStart {
            prefix_id: 8,
            message_count: 14,
            system_id: Some(100),
            tools_id: Some(201),
            opening_id: Some(300),
        };
        assert_eq!(
            cross_run_drift(previous, tools_moved),
            Some(CrossRunDrift::OpeningMoved {
                moved: vec!["tools"]
            }),
            "only the tools section moved"
        );
        let everything_moved = PrefixStart {
            prefix_id: 9,
            message_count: 14,
            system_id: Some(101),
            tools_id: Some(202),
            opening_id: Some(303),
        };
        assert_eq!(
            cross_run_drift(previous, everything_moved),
            Some(CrossRunDrift::OpeningMoved {
                moved: vec!["system", "tools", "opening"]
            })
        );
        // Pre-attribution payloads (older binaries' events) stay
        // unattributed, exactly as before.
        let legacy_previous = PrefixStart {
            prefix_id: 7,
            message_count: 12,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        let legacy_current = PrefixStart {
            prefix_id: 8,
            message_count: 14,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        assert_eq!(
            cross_run_drift(legacy_previous, legacy_current),
            Some(CrossRunDrift::OpeningMoved { moved: Vec::new() })
        );
    }

    #[test]
    fn cross_run_opening_move_is_classified_before_any_count_comparison() {
        let previous = PrefixStart {
            prefix_id: 7,
            message_count: 12,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        let moved_and_shrunk = PrefixStart {
            prefix_id: 8,
            message_count: 4,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        assert_eq!(
            cross_run_drift(previous, moved_and_shrunk),
            Some(CrossRunDrift::OpeningMoved { moved: Vec::new() }),
            "the opening move is the bigger re-bill and wins the classification"
        );
    }

    #[test]
    fn cross_run_history_shrink_is_classified_with_the_counts() {
        let previous = PrefixStart {
            prefix_id: 7,
            message_count: 12,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        let shrunk = PrefixStart {
            prefix_id: 7,
            message_count: 9,
            system_id: None,
            tools_id: None,
            opening_id: None,
        };
        assert_eq!(
            cross_run_drift(previous, shrunk),
            Some(CrossRunDrift::HistoryShrunk { from: 12, to: 9 })
        );
    }

    #[test]
    fn hash_into_matches_the_reference_to_vec_hash_byte_for_byte() {
        // The reusable-buffer serialization must produce the exact hash the
        // fresh-allocation path produced — persisted `oxloop.prefix.start`
        // ids compare across binary versions, so the hash inputs can never
        // drift with an implementation change.
        let reference = |value: &serde_json::Value| {
            let mut hasher = DefaultHasher::new();
            match serde_json::to_vec(value) {
                Ok(bytes) => bytes.hash(&mut hasher),
                Err(_) => 0_u8.hash(&mut hasher),
            }
            hasher.finish()
        };
        for value in [
            serde_json::json!(null),
            serde_json::json!(""),
            serde_json::json!("determinism émigré 中文"),
            serde_json::json!({"role": "assistant", "n": 42, "nested": [1, "two", null]}),
        ] {
            let mut hasher = DefaultHasher::new();
            hash_into(&value, &mut hasher);
            assert_eq!(hasher.finish(), reference(&value), "hash drift on {value}");
        }
    }
}
