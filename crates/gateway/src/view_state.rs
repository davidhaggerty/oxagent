//! Ephemeral per-session viewer presence ("the phone is watching this run").
//!
//! A client heartbeats `POST /api/v1/sessions/:id/view-state` while its view
//! of the session is foregrounded; any client lists the live viewers with
//! `GET` on the same path. Deliberately gateway-memory only — presence is
//! worth neither a schema table nor restart durability, because every client
//! re-heartbeats well inside the TTL and rebuilds the picture on its own
//! after a restart.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How long one heartbeat keeps a viewer "present". Clients refresh well
/// inside this window; a viewer that stops (app backgrounded, tab closed)
/// ages out silently.
pub(crate) const VIEW_STATE_TTL: Duration = Duration::from_secs(30);

/// Upper bound on concurrent viewer entries across all sessions. Viewer
/// labels are client-supplied, so the cap (evicting the stalest entry first)
/// is what keeps a looping client from growing the map without limit.
const MAX_ENTRIES: usize = 1024;

/// Upper bound on one viewer label or view tag, in characters.
const MAX_LABEL_CHARS: usize = 64;

/// A viewer currently present on a session.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ViewerState {
    pub viewer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
}

/// One presence entry: the last heartbeat and the optional view tag, keyed by
/// (session, viewer).
type ViewerEntry = (Instant, Option<String>);

#[derive(Debug, Default)]
pub struct ViewStateRegistry {
    entries: std::sync::Mutex<HashMap<(String, String), ViewerEntry>>,
    ttl: Duration,
}

impl ViewStateRegistry {
    pub fn new() -> Self {
        Self {
            ttl: VIEW_STATE_TTL,
            ..Default::default()
        }
    }

    #[cfg(test)]
    fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            ..Default::default()
        }
    }

    /// Whether `label` is a valid client-supplied label: non-empty after
    /// trimming, within the character cap. Returns the trimmed label.
    pub(crate) fn validate_label(label: &str) -> Option<String> {
        let trimmed = label.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_LABEL_CHARS {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    /// Record (or refresh) a viewer's presence on a session and return the
    /// session's live viewer list after the refresh, sorted by label.
    pub fn heartbeat(
        &self,
        session_id: &str,
        viewer: &str,
        view: Option<String>,
    ) -> Vec<ViewerState> {
        let mut entries = self.entries.lock().expect("view-state mutex poisoned");
        let now = Instant::now();
        entries.retain(|_, (seen, _)| now.duration_since(*seen) <= self.ttl);
        entries.insert((session_id.to_string(), viewer.to_string()), (now, view));
        while entries.len() > MAX_ENTRIES {
            let stalest = entries
                .iter()
                .min_by_key(|(_, (seen, _))| *seen)
                .map(|(key, _)| key.clone());
            match stalest {
                Some(key) => {
                    entries.remove(&key);
                }
                None => break,
            }
        }
        live_viewers(&entries, session_id)
    }

    /// The session's live viewers, sorted by label.
    pub(crate) fn active_viewers(&self, session_id: &str) -> Vec<ViewerState> {
        let entries = self.entries.lock().expect("view-state mutex poisoned");
        let now = Instant::now();
        // Expired entries are dropped on read, not just filtered: sessions
        // nobody returns to must not accumulate debris forever.
        let mut pruned = entries.clone();
        pruned.retain(|_, (seen, _)| now.duration_since(*seen) <= self.ttl);
        live_viewers(&pruned, session_id)
    }
}

fn live_viewers(
    entries: &HashMap<(String, String), ViewerEntry>,
    session_id: &str,
) -> Vec<ViewerState> {
    let mut viewers: Vec<ViewerState> = entries
        .iter()
        .filter(|((session, _), _)| session == session_id)
        .map(|((_, viewer), (_, view))| ViewerState {
            viewer: viewer.clone(),
            view: view.clone(),
        })
        .collect();
    viewers.sort_by(|left, right| left.viewer.cmp(&right.viewer));
    viewers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_lists_the_viewer_and_updates_the_view() {
        let registry = ViewStateRegistry::new();
        let viewers = registry.heartbeat("s1", "phone", Some("run".into()));
        assert_eq!(viewers.len(), 1);
        assert_eq!(viewers[0].viewer, "phone");
        assert_eq!(viewers[0].view.as_deref(), Some("run"));

        // A second viewer coexists; the first keeps its row.
        let viewers = registry.heartbeat("s1", "desktop", None);
        let names: Vec<&str> = viewers.iter().map(|v| v.viewer.as_str()).collect();
        assert_eq!(names, ["desktop", "phone"]);

        // Re-heartbeating with a new view replaces, never duplicates.
        let viewers = registry.heartbeat("s1", "phone", Some("review".into()));
        assert_eq!(viewers.len(), 2);
        let phone = viewers.iter().find(|v| v.viewer == "phone").unwrap();
        assert_eq!(phone.view.as_deref(), Some("review"));

        // Sessions are isolated.
        assert!(registry.active_viewers("s2").is_empty());
    }

    #[tokio::test]
    async fn viewers_age_out_after_the_ttl() {
        let registry = ViewStateRegistry::with_ttl(Duration::from_millis(40));
        registry.heartbeat("s1", "phone", None);
        assert_eq!(registry.active_viewers("s1").len(), 1);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(registry.active_viewers("s1").is_empty());
    }

    #[test]
    fn labels_are_trimmed_capped_and_rejected_when_empty() {
        assert_eq!(
            ViewStateRegistry::validate_label("  phone  ").as_deref(),
            Some("phone")
        );
        assert!(ViewStateRegistry::validate_label("").is_none());
        assert!(ViewStateRegistry::validate_label("   ").is_none());
        let long = "x".repeat(MAX_LABEL_CHARS + 1);
        assert!(ViewStateRegistry::validate_label(&long).is_none());
        assert!(ViewStateRegistry::validate_label(&"x".repeat(MAX_LABEL_CHARS)).is_some());
    }
}
