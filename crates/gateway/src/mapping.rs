//! Gateway event mappers — pure functions that translate internal
//! [`RuntimeEvent`] payloads to the existing `GatewayMessage` event names and
//! JSON payloads that SSE/WebSocket clients consume.
//!
//! These are the single point of compatibility between the typed internal event
//! model and the wire format. Every new event variant must be mapped here.
//!
//! The mapper functions are pure: they take a [`RuntimeEvent`] reference and
//! return `(event_name, payload)` or `None` (if the event should not be
//! forwarded to wire clients). No state, no I/O, no side effects.

use crate::protocol::GatewayMessage;
use shared::events::{RuntimeEvent, RuntimeEventPayload};

/// Map a [`RuntimeEvent`] to a [`GatewayMessage`] for wire broadcast.
/// Returns `None` if the event has no wire equivalent (e.g. internal-only
/// events that don't need to be forwarded to SSE/WebSocket clients).
pub(crate) fn map_event_to_wire(event: &RuntimeEvent) -> Option<GatewayMessage> {
    let (name, data) = match &event.payload {
        RuntimeEventPayload::AgentActivity(envelope) => {
            // The full AgentActivityEvent envelope IS the established wire
            // shape: `{sequence, session_id, run_id, swarm?, activity, ...}`.
            ("oxloop.event", serde_json::to_value(envelope).ok()?)
        }
        RuntimeEventPayload::OxLoop(oxloop) => {
            // Preserve the scalar session/run fields that the router SSE
            // filter and existing desktop bridge use to associate deltas.
            let mut data = serde_json::to_value(oxloop).ok()?.as_object()?.clone();
            if let Some(session_id) = &event.session_id {
                data.insert("session_id".to_string(), serde_json::json!(session_id));
            }
            if let Some(run_id) = &event.run_id {
                data.insert("run_id".to_string(), serde_json::json!(run_id));
            }
            ("oxloop.event", serde_json::Value::Object(data))
        }
        RuntimeEventPayload::SwarmProgress(event) => {
            ("swarm.progress", serde_json::to_value(event).ok()?)
        }
        RuntimeEventPayload::SessionTitle(title) => {
            // The channel-level surface keys off `data.session_id`, so the
            // typed field is what a client matches on — no envelope injection
            // needed here.
            (
                crate::protocol::events::SESSION_TITLE,
                serde_json::json!({
                    "session_id": title.session_id,
                    "title": title.title,
                }),
            )
        }
        RuntimeEventPayload::GoalEvent(goal_event) => {
            let name = match goal_event.kind.as_str() {
                "progress" => crate::protocol::events::GOAL_PROGRESS,
                "completed" => crate::protocol::events::GOAL_COMPLETED,
                "blocked" => crate::protocol::events::GOAL_BLOCKED,
                _ => crate::protocol::events::GOAL_STATUS_CHANGED,
            };
            (name, serde_json::to_value(goal_event).ok()?)
        }
        RuntimeEventPayload::RouterDecision(decision) => (
            "router.progress",
            serde_json::json!({
                "session_id": event.session_id,
                "router_run_id": event.run_id,
                "decision": decision_json(decision),
            }),
        ),
        RuntimeEventPayload::RunTerminal(terminal) => {
            let kind = terminal.kind.as_str();
            match kind {
                "swarm" => (
                    "swarm.completed",
                    serde_json::json!({
                        "session_id": event.session_id,
                        "swarm_run_id": terminal.run_id,
                        "status": terminal.status,
                        "tokens_used": terminal.tokens_used,
                        "duration_ms": terminal.duration_ms,
                        "error": terminal.error,
                    }),
                ),
                "router" => (
                    "router.completed",
                    serde_json::json!({
                        "session_id": event.session_id,
                        "router_run_id": terminal.run_id,
                        "status": terminal.status,
                        "run_tokens": terminal.tokens_used,
                        "duration_ms": terminal.duration_ms,
                        "error": terminal.error,
                    }),
                ),
                _ => (
                    crate::protocol::events::RUN_COMPLETED,
                    // The struct carries no session scalar, but the oxloop
                    // re-attach stream's terminal-close classifies on
                    // `data.session_id` — inject it like the OxLoop arm does,
                    // or the documented terminal frame can never classify.
                    {
                        let mut data = serde_json::to_value(terminal).ok()?;
                        if let Some(session_id) = &event.session_id {
                            if let Some(object) = data.as_object_mut() {
                                object.insert(
                                    "session_id".to_string(),
                                    serde_json::json!(session_id),
                                );
                            }
                        }
                        data
                    },
                ),
            }
        }
    };
    Some(GatewayMessage::event(name, data))
}

fn decision_json(decision: &shared::brain_router::RouterDecision) -> serde_json::Value {
    serde_json::json!({
        "chosen_agent": decision.chosen_agent,
        "chosen_role": decision.chosen_role.as_str(),
        "strategy": decision.strategy,
        "confidence": decision.confidence,
        "rationale": decision.rationale,
        "router_tokens": decision.router_tokens,
        "router_latency_ms": decision.router_latency_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::brain_router::RouterDecision;
    use shared::events::*;
    use shared::swarm::SwarmProgressEvent;

    #[test]
    fn maps_a_session_title_to_the_channel_wire_event() {
        // The auto-title generator names a thread MID-RUN. The wire contract is
        // a flat `{session_id, title}` on its own channel-level event, so a
        // client that is not holding the run's stream (the desktop's bus
        // watcher, a phone) still learns the name.
        let event = RuntimeEvent {
            sequence: 7,
            occurred_at: chrono::Utc::now(),
            session_id: Some("sess-1".into()),
            run_id: None,
            payload: RuntimeEventPayload::SessionTitle(SessionTitleEvent {
                session_id: "sess-1".into(),
                title: "Cargo Release Prep".into(),
            }),
        };
        let msg = map_event_to_wire(&event).unwrap();
        match msg {
            GatewayMessage::Event(e) => {
                assert_eq!(e.name, crate::protocol::events::SESSION_TITLE);
                assert_eq!(e.data["session_id"], "sess-1");
                assert_eq!(e.data["title"], "Cargo Release Prep");
            }
        }
        // A title is channel-level: it must ride the global events ring, which
        // excludes only the per-run activity envelope.
        assert!(crate::event_bus::is_channel_event(
            crate::protocol::events::SESSION_TITLE
        ));
    }

    #[test]
    fn maps_run_terminal_to_wire_event() {
        let event = RuntimeEvent {
            sequence: 1,
            occurred_at: chrono::Utc::now(),
            session_id: None,
            run_id: Some("run-9".into()),
            payload: RuntimeEventPayload::RunTerminal(shared::events::RunTerminal {
                run_id: "run-9".into(),
                kind: "chat".into(),
                status: "completed".into(),
                tokens_used: Some(42),
                duration_ms: 1500,
                error: None,
            }),
        };
        let msg = map_event_to_wire(&event).unwrap();
        match msg {
            GatewayMessage::Event(e) => {
                assert_eq!(e.name, "run.completed");
                assert_eq!(e.data["run_id"], "run-9");
                assert_eq!(e.data["status"], "completed");
            }
        }
    }

    #[test]
    fn maps_agent_activity_envelope_verbatim() {
        // The wire frame carries the FULL envelope — session/run scalars and
        // the swarm child ref — not a bare activity. That shape is what the
        // per-run swarm SSE filter and the desktop's live folds route on.
        let envelope = shared::activity::AgentActivityEvent {
            transcript_attempt: None,
            schema_version: shared::activity::AGENT_ACTIVITY_SCHEMA_VERSION,
            sequence: 4,
            session_id: "child-sess".into(),
            run_id: "child-run".into(),
            parent_session_id: Some("parent".into()),
            swarm: Some(shared::activity::SwarmChildRef {
                swarm_run_id: "swarm-1".into(),
                wave_index: 1,
                child_index: 2,
                worker_slot: 2,
                profile_id: "grug".into(),
            }),
            timestamp: chrono::Utc::now(),
            activity: shared::activity::AgentActivity::RunStarted {
                label: "worker turn".into(),
            },
            durable: false,
        };
        let event = RuntimeEvent {
            sequence: 3,
            occurred_at: chrono::Utc::now(),
            session_id: Some("child-sess".into()),
            run_id: Some("child-run".into()),
            payload: RuntimeEventPayload::AgentActivity(envelope),
        };
        let msg = map_event_to_wire(&event).unwrap();
        match msg {
            GatewayMessage::Event(e) => {
                assert_eq!(e.name, "oxloop.event");
                assert_eq!(e.data["session_id"], "child-sess");
                assert_eq!(e.data["run_id"], "child-run");
                assert_eq!(e.data["swarm"]["swarm_run_id"], "swarm-1");
                assert_eq!(e.data["activity"]["type"], "run_started");
            }
        }
    }

    #[test]
    fn maps_swarm_progress_to_wire_event() {
        let event = RuntimeEvent {
            sequence: 2,
            occurred_at: chrono::Utc::now(),
            session_id: Some("sess-1".into()),
            run_id: Some("run-1".into()),
            payload: RuntimeEventPayload::SwarmProgress(SwarmProgressEvent {
                session_id: "sess-1".into(),
                swarm_run_id: "swarm-1".into(),
                wave_index: 1,
                phase: shared::swarm::SwarmPhase::Started,
                child_index: 1,
                wave_size: 3,
                specialist: "worker-1".into(),
                task_preview: "do the thing".into(),
                child_session_id: None,
                artifact: None,
                step_count: None,
            }),
        };
        let msg = map_event_to_wire(&event).unwrap();
        match msg {
            GatewayMessage::Event(e) => {
                assert_eq!(e.name, "swarm.progress");
                assert_eq!(e.data["phase"], "started");
            }
        }
    }

    #[test]
    fn maps_goal_events_to_their_wire_names() {
        let make = |kind: &str| RuntimeEvent {
            sequence: 5,
            occurred_at: chrono::Utc::now(),
            session_id: Some("sess-1".into()),
            run_id: None,
            payload: RuntimeEventPayload::GoalEvent(shared::events::GoalEvent {
                kind: kind.into(),
                session_id: "sess-1".into(),
                status: "active".into(),
                iteration: Some(3),
                tokens_used: Some(12_400),
                token_budget: Some(50_000),
                reason: None,
                next_action: None,
                blocked_by: None,
            }),
        };
        for (kind, expected) in [
            ("progress", "goal.progress"),
            ("status_changed", "goal.status_changed"),
            ("completed", "goal.completed"),
            ("blocked", "goal.blocked"),
        ] {
            let msg = map_event_to_wire(&make(kind)).unwrap();
            match msg {
                GatewayMessage::Event(e) => {
                    assert_eq!(e.name, expected, "kind {kind} must map to {expected}");
                    assert_eq!(e.data["session_id"], "sess-1");
                    assert_eq!(e.data["iteration"], 3);
                }
            }
        }
    }

    #[test]
    fn maps_router_decision_to_wire_event() {
        let event = RuntimeEvent {
            sequence: 3,
            occurred_at: chrono::Utc::now(),
            session_id: Some("sess-1".into()),
            run_id: None,
            payload: RuntimeEventPayload::RouterDecision(RouterDecision {
                chosen_agent: "small-1".into(),
                chosen_role: shared::brain_router::BrainRole::Small,
                strategy: "deterministic",
                confidence: 0.85,
                rationale: "small task, no attachments".into(),
                router_tokens: None,
                router_latency_ms: 5,
            }),
        };
        let msg = map_event_to_wire(&event).unwrap();
        match msg {
            GatewayMessage::Event(e) => {
                assert_eq!(e.name, "router.progress");
                assert_eq!(e.data["decision"]["chosen_agent"], "small-1");
            }
        }
    }

    #[test]
    fn maps_oxloop_event_with_legacy_scalar_fields() {
        let event = RuntimeEvent {
            sequence: 4,
            occurred_at: chrono::Utc::now(),
            session_id: Some("sess-1".into()),
            run_id: Some("run-1".into()),
            payload: RuntimeEventPayload::OxLoop(OxLoopEvent {
                runtime: "oxloop".into(),
                status: "Running".into(),
                current_iteration: Some(2),
                telemetry: serde_json::json!({"prompt_tokens": 12}),
                event: serde_json::json!({"name": "oxloop.iteration.started"}),
                seq: Some(41),
            }),
        };
        let msg = map_event_to_wire(&event).unwrap();
        match msg {
            GatewayMessage::Event(message) => {
                assert_eq!(message.name, "oxloop.event");
                assert_eq!(message.data["runtime"], "oxloop");
                assert_eq!(message.data["current_iteration"], 2);
                assert_eq!(message.data["event"]["name"], "oxloop.iteration.started");
                assert_eq!(message.data["session_id"], "sess-1");
                assert_eq!(message.data["seq"], 41, "replay cursor rides the frame");
            }
        }
    }

    #[test]
    fn run_completed_carries_session_for_stream_classification() {
        let event = RuntimeEvent {
            sequence: 5,
            occurred_at: chrono::Utc::now(),
            session_id: Some("sess-9".into()),
            run_id: Some("run-9".into()),
            payload: RuntimeEventPayload::RunTerminal(RunTerminal {
                run_id: "run-9".into(),
                kind: "goal".into(),
                status: "completed".into(),
                tokens_used: Some(7),
                duration_ms: 900,
                error: None,
            }),
        };
        let msg = map_event_to_wire(&event).unwrap();
        match msg {
            GatewayMessage::Event(message) => {
                assert_eq!(message.name, "run.completed");
                assert_eq!(message.data["session_id"], "sess-9");
                assert_eq!(message.data["run_id"], "run-9");
                assert_eq!(message.data["status"], "completed");
            }
        }
    }
}
