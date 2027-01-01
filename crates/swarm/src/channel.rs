//! Shared wave board — sibling-communication backend for Grug Swarm children.
//!
//! The orchestrator creates one [`SharedWaveChannel`] per wave and binds an
//! [`AuthoredChannel`] view into every child's run bindings; the `swarm_channel`
//! tool posts to / reads from it through the [`WaveChannel`] seam in
//! `crates/tools`. Broadcast-only: every note is visible to every child
//! (including its own), so coordination stays auditable and there is no
//! addressing bookkeeping for small models to get wrong.

use std::sync::Mutex;

use chrono::Utc;
use shared::error::{Error, Result};
use tools::{WaveChannel, WaveNote};

/// Cap on notes per wave board. A full board rejects further posts with a
/// clear error rather than silently evicting — waves are bounded anyway, and
/// a lost note is worse than a loud stop.
pub const MAX_WAVE_NOTES: usize = 1024;

/// Cap on a single note's size, in characters. Rejected, never truncated.
pub const MAX_NOTE_CHARS: usize = 4000;

#[derive(Debug, Default)]
struct Board {
    next_seq: u64,
    notes: Vec<WaveNote>,
    /// Per-author activity counters (posts / chosen reads / automatic host
    /// deliveries), keyed by the author label each view was bound with. The
    /// snapshot feeds the run ledger's collaboration-uptake telemetry at
    /// drain.
    activity: std::collections::HashMap<String, shared::swarm::ChannelActivity>,
}

/// The wave-scoped shared board.
#[derive(Debug, Default)]
pub struct SharedWaveChannel {
    board: Mutex<Board>,
}

impl SharedWaveChannel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The post pipeline shared by every view (children post through an
    /// [`AuthoredChannel`], the operator through the registry) — trim, cap
    /// checks, sequence assignment. Inherent so the trait impls and the
    /// registry call one body.
    pub(crate) async fn post_inner(&self, author: String, message: String) -> Result<WaveNote> {
        let message = message.trim().to_string();
        if message.is_empty() {
            return Err(Error::Agent(
                "swarm_channel: an empty note is not worth posting".to_string(),
            ));
        }
        if message.chars().count() > MAX_NOTE_CHARS {
            return Err(Error::Agent(format!(
                "swarm_channel: note exceeds the {MAX_NOTE_CHARS}-character cap \
                 — post the short version and point siblings at the file"
            )));
        }
        let mut board = self.board.lock().expect("wave board lock poisoned");
        if board.notes.len() >= MAX_WAVE_NOTES {
            return Err(Error::Agent(format!(
                "swarm_channel: the wave board is full ({MAX_WAVE_NOTES} notes) \
                 — coordinate concisely"
            )));
        }
        board.next_seq += 1;
        let note = WaveNote {
            seq: board.next_seq,
            author,
            at: Utc::now(),
            message,
        };
        board.notes.push(note.clone());
        Self::record_activity(&mut board.activity, &note.author, |activity| {
            activity.posts += 1;
        });
        Ok(note)
    }

    /// Fold one author-keyed counter bump into the board's activity map.
    fn record_activity(
        activity: &mut std::collections::HashMap<String, shared::swarm::ChannelActivity>,
        author: &str,
        bump: impl FnOnce(&mut shared::swarm::ChannelActivity),
    ) {
        bump(activity.entry(author.to_string()).or_default());
    }

    /// Snapshot the per-author activity counters at wave drain — the
    /// collaboration-uptake input for the run ledger. Entries are keyed by
    /// author label, so the clone scales with authors, never with notes: at
    /// most the wave's worker labels (`[swarm] max_workers`, hard-capped at
    /// 64) plus [`OPERATOR_STEER_AUTHOR`] — 65 keys worst case.
    pub fn channel_activity(
        &self,
    ) -> std::collections::HashMap<String, shared::swarm::ChannelActivity> {
        self.board
            .lock()
            .expect("wave board lock poisoned")
            .activity
            .clone()
    }

    /// Bump one counter on this author's activity entry (lock held only for
    /// the mutation; no await inside).
    fn bump_activity(&self, author: &str, bump: impl FnOnce(&mut shared::swarm::ChannelActivity)) {
        let mut board = self.board.lock().expect("wave board lock poisoned");
        Self::record_activity(&mut board.activity, author, bump);
    }

    /// An author-stamped view of this board for one child. Every `post` through
    /// the returned handle carries the given label; `read` sees the whole wave.
    pub fn authored(self: &std::sync::Arc<Self>, author: impl Into<String>) -> AuthoredChannel {
        AuthoredChannel {
            board: std::sync::Arc::clone(self),
            author: author.into(),
            cursor: std::sync::Mutex::new(0),
        }
    }
}

/// A [`WaveChannel`] view that stamps a fixed author label on every post.
/// One per child run; shares the wave's underlying board. Carries the child's
/// delivery cursor so [`WaveChannel::read_unread`] hands each note to this
/// child exactly once across both read paths (the `swarm_channel` tool and
/// the runner's iteration-boundary injection).
#[derive(Debug)]
pub struct AuthoredChannel {
    board: std::sync::Arc<SharedWaveChannel>,
    author: String,
    cursor: std::sync::Mutex<u64>,
}

#[async_trait::async_trait]
impl WaveChannel for SharedWaveChannel {
    async fn post(&self, author: String, message: String) -> Result<WaveNote> {
        self.post_inner(author, message).await
    }

    async fn read(&self, since_seq: u64) -> Result<Vec<WaveNote>> {
        Ok(self.notes_since(since_seq))
    }

    fn note_count(&self) -> usize {
        self.board
            .lock()
            .expect("wave board lock poisoned")
            .notes
            .len()
    }

    fn posting_authors(&self) -> usize {
        self.board
            .lock()
            .expect("wave board lock poisoned")
            .activity
            .iter()
            .filter(|(author, activity)| activity.posts > 0 && !is_controller_author(author))
            .count()
    }
}

impl SharedWaveChannel {
    /// Sync read — the note filter behind the async trait method, also used
    /// by the registry's operator-facing snapshot and the orchestrator's
    /// drain-time durable persist (the lock is held only for the clone; no
    /// await inside).
    pub(crate) fn notes_since(&self, since_seq: u64) -> Vec<WaveNote> {
        let board = self.board.lock().expect("wave board lock poisoned");
        let first = board.notes.partition_point(|note| note.seq <= since_seq);
        board.notes[first..].to_vec()
    }
}

#[async_trait::async_trait]
impl WaveChannel for AuthoredChannel {
    async fn post(&self, _author: String, message: String) -> Result<WaveNote> {
        // The author label comes from the child's worker slot, fixed at bind
        // time — the model never supplies it.
        self.board.post_inner(self.author.clone(), message).await
    }

    async fn read(&self, since_seq: u64) -> Result<Vec<WaveNote>> {
        Ok(self.read_snapshot(since_seq, || {}))
    }

    /// Everything above this view's unread cursor, oldest first, advancing
    /// the cursor to the newest delivered note. Only the unread suffix is cloned.
    async fn read_unread(&self) -> Result<Vec<WaveNote>> {
        let notes = self.drain_unread().await;
        // The tool's bare read is also a chosen read (see `read` above); the
        // host's automatic deliveries go through `read_unread_automatic`
        // instead, so the two never blur in the telemetry.
        self.board.bump_activity(&self.author, |activity| {
            activity.reads += 1;
        });
        notes
    }

    async fn read_unread_automatic(&self) -> Result<Vec<WaveNote>> {
        let notes = self.drain_unread().await;
        // Only a boundary that actually carried notes is a delivery. The
        // runner polls every iteration boundary, so counting the call would
        // report one delivery per turn, even if no notes arrived.
        if notes.as_ref().is_ok_and(|notes| !notes.is_empty()) {
            self.board.bump_activity(&self.author, |activity| {
                activity.automatic_deliveries += 1;
            });
        }
        notes
    }

    fn note_count(&self) -> usize {
        self.board.note_count()
    }

    fn posting_authors(&self) -> usize {
        self.board.posting_authors()
    }
}

impl AuthoredChannel {
    /// Advance this view's delivery cursor and return the notes it covered —
    /// the shared mechanics of the tool read and the host injection, with no
    /// counter side effects; each caller classifies its own delivery.
    async fn drain_unread(&self) -> Result<Vec<WaveNote>> {
        let mut cursor = self.cursor.lock().expect("wave channel cursor poisoned");
        let notes = self.board.notes_since(*cursor);
        if let Some(newest) = notes.last() {
            *cursor = newest.seq;
        }
        Ok(notes)
    }

    fn read_snapshot(&self, since_seq: u64, after_snapshot: impl FnOnce()) -> Vec<WaveNote> {
        let mut cursor = self.cursor.lock().expect("wave channel cursor poisoned");
        let notes = self.board.notes_since(since_seq);
        after_snapshot();
        // Advance only over the snapshot actually returned, under the same
        // cursor lock used by automatic delivery.
        if let Some(newest) = notes.last() {
            *cursor = (*cursor).max(newest.seq);
        }
        drop(cursor);
        // A chosen read — the child asked the `swarm_channel` tool for the
        // board — is collaboration uptake; count it under this view's label.
        self.board.bump_activity(&self.author, |activity| {
            activity.reads += 1;
        });
        notes
    }
}

/// The author label the operator's steered messages carry on a wave board.
/// Children see the steer as just another note, attributable to the operator
/// — never a sibling, never the planner.
pub const OPERATOR_STEER_AUTHOR: &str = "operator (steer)";

/// The author label a planner's `swarm_steer` note carries. Distinct from the
/// operator's label so a child (and the operator reading the board) can tell
/// whose instruction it is, and excluded from the worker-presence count for
/// the same reason.
pub const PLANNER_STEER_AUTHOR: &str = "big brain (steer)";

/// Whether a board author is a controller — the operator or the planner —
/// rather than a wave worker. The presence counters count workers only: a
/// steer is not a sibling coordinating.
fn is_controller_author(author: &str) -> bool {
    author == OPERATOR_STEER_AUTHOR || author == PLANNER_STEER_AUTHOR
}

/// Live-wave boards by parent session id — the bridge between the gateway's
/// mid-run steering path and the waves in flight. `swarm_spawn` registers a
/// wave's board here for the wave's lifetime (see `WaveRegistration`), so a
/// steered operator message can be posted onto the board mid-wave where
/// children that consult `swarm_channel` read it on their next poll. A
/// session's concurrent waves stack; the map only ever holds boards of waves
/// that are actually running.
///
/// This is the steering × swarm join: without it the wave board is a
/// call-local variable inside the orchestrator, invisible outside the wave —
/// the operator's only reach was the NEXT parent turn, after the whole wave
/// finished.
///
/// Each entry carries the wave's true index and its swarm run id: the
/// operator board read labels waves by run history (not registration
/// ordinal), and the gateway's live `swarm.wave_note` emission needs the run
/// id to route the event to the per-run SSE stream.
#[derive(Debug, Default)]
pub struct WaveBoardRegistry {
    boards: Mutex<std::collections::HashMap<String, Vec<LiveWave>>>,
}

/// One live wave's board plus the identity needed to reach it from outside
/// the orchestrator.
#[derive(Clone, Debug)]
struct LiveWave {
    board: std::sync::Arc<SharedWaveChannel>,
    wave_index: i64,
    swarm_run_id: String,
}

/// Where an operator note landed. One entry per live board that accepted the
/// note — the gateway emits a live `swarm.wave_note` event per landing so
/// clients update the board feed without a poll.
#[derive(Debug, Clone)]
pub struct OperatorNoteLanding {
    pub swarm_run_id: String,
    pub wave_index: i64,
    pub note: WaveNote,
}

/// One note's delivery attempt across the session's live wave boards: what
/// landed, and what each refusing board said. A refusal is not an absence —
/// the planner's corrective note can be too long for the board cap while the
/// wave is alive and working.
#[derive(Debug, Clone, Default)]
pub struct NotePostReport {
    pub landings: Vec<OperatorNoteLanding>,
    pub rejections: Vec<String>,
}

impl WaveBoardRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn register(
        &self,
        session_id: &str,
        wave_index: i64,
        swarm_run_id: &str,
        board: std::sync::Arc<SharedWaveChannel>,
    ) {
        self.boards
            .lock()
            .expect("wave board registry lock poisoned")
            .entry(session_id.to_string())
            .or_default()
            .push(LiveWave {
                board,
                wave_index,
                swarm_run_id: swarm_run_id.to_string(),
            });
    }

    /// Remove one board (by Arc identity). Called when its wave drains — on
    /// every exit path, via [`WaveRegistration`]'s Drop.
    fn remove(&self, session_id: &str, board: &std::sync::Arc<SharedWaveChannel>) {
        let mut boards = self
            .boards
            .lock()
            .expect("wave board registry lock poisoned");
        if let Some(list) = boards.get_mut(session_id) {
            list.retain(|live| !std::sync::Arc::ptr_eq(&live.board, board));
            if list.is_empty() {
                boards.remove(session_id);
            }
        }
    }

    /// Post the operator's steered message onto every live board of the
    /// session, verbatim, attributed to [`OPERATOR_STEER_AUTHOR`]. Returns
    /// one [`OperatorNoteLanding`] per board that accepted the note — empty
    /// when no wave is live, or every live board rejected the note (its own
    /// caps apply). An empty return never fails the steer: the next-turn
    /// contract is unchanged.
    pub async fn post_operator_note(
        &self,
        session_id: &str,
        message: &str,
    ) -> Vec<OperatorNoteLanding> {
        self.post_note(session_id, OPERATOR_STEER_AUTHOR, message)
            .await
    }

    /// Post `message` onto every live board of the session under `author`,
    /// verbatim. One landing per board that accepted it — empty when no wave
    /// is live or every board rejected the note. The operator steer and the
    /// planner's `swarm_steer` are one delivery path with different authors:
    /// a planner's note must never read as the operator's.
    pub async fn post_note(
        &self,
        session_id: &str,
        author: &str,
        message: &str,
    ) -> Vec<OperatorNoteLanding> {
        self.post_note_report(session_id, author, message)
            .await
            .landings
    }

    /// Every live board's answer to one note: the landings, and one reason
    /// per live board that refused it (over a board cap, empty). Empty
    /// `rejections` plus empty `landings` means no wave is live — a caller
    /// that reports "no live board" for a refused note tells the planner its
    /// wave died when the board is alive and the note was the problem.
    pub async fn post_note_report(
        &self,
        session_id: &str,
        author: &str,
        message: &str,
    ) -> NotePostReport {
        let message = message.trim().to_string();
        if message.is_empty() {
            return NotePostReport::default();
        }
        let waves = {
            let boards = self
                .boards
                .lock()
                .expect("wave board registry lock poisoned");
            boards.get(session_id).cloned().unwrap_or_default()
        };
        let mut report = NotePostReport::default();
        for wave in waves {
            match wave
                .board
                .post_inner(author.to_string(), message.clone())
                .await
            {
                Ok(note) => report.landings.push(OperatorNoteLanding {
                    swarm_run_id: wave.swarm_run_id,
                    wave_index: wave.wave_index,
                    note,
                }),
                Err(error) => report.rejections.push(error.to_string()),
            }
        }
        report
    }

    /// Snapshot every live wave board's notes for a session — the operator's
    /// READ side of the board. Boards come back in registration order (wave
    /// order: a session's concurrent waves stack), each with its notes in
    /// post order, labeled by the wave's TRUE index within its run. Empty
    /// when no wave is live — a valid polled state, not an error. Live waves
    /// only here; the wave's final state persists at drain
    /// (`swarm_wave_notes`), which the runtime board read merges with the
    /// live waves so drained earlier waves stay visible mid-run.
    pub fn snapshot_notes(&self, session_id: &str) -> Vec<WaveBoardSnapshot> {
        let waves = {
            let boards = self
                .boards
                .lock()
                .expect("wave board registry lock poisoned");
            boards.get(session_id).cloned().unwrap_or_default()
        };
        waves
            .iter()
            .map(|wave| WaveBoardSnapshot {
                wave: wave.wave_index.max(0) as usize,
                notes: wave.board.notes_since(0),
            })
            .collect()
    }
}

/// One live wave's notes, for the operator-facing board read surface.
#[derive(Debug, Clone)]
pub struct WaveBoardSnapshot {
    /// The wave's true index within its swarm run (1-based, mirrors
    /// `SwarmSpawnRequest::wave_index`) — clients label the feed "Wave N"
    /// with this value directly, and the runtime's history merge keys on it.
    pub wave: usize,
    pub notes: Vec<WaveNote>,
}

/// Drop guard tying a wave board's registry entry to the wave's lifetime:
/// `swarm_spawn` creates one after building the board, so every exit path —
/// drain, first-error sibling abort, panic — unregisters the board.
#[derive(Debug)]
pub struct WaveRegistration {
    registry: std::sync::Arc<WaveBoardRegistry>,
    session_id: String,
    board: std::sync::Arc<SharedWaveChannel>,
}

impl WaveRegistration {
    pub fn new(
        registry: std::sync::Arc<WaveBoardRegistry>,
        session_id: impl Into<String>,
        wave_index: i64,
        swarm_run_id: impl Into<String>,
        board: std::sync::Arc<SharedWaveChannel>,
    ) -> Self {
        let session_id = session_id.into();
        registry.register(
            &session_id,
            wave_index,
            &swarm_run_id.into(),
            std::sync::Arc::clone(&board),
        );
        Self {
            registry,
            session_id,
            board,
        }
    }
}

impl Drop for WaveRegistration {
    fn drop(&mut self) {
        self.registry.remove(&self.session_id, &self.board);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn explicit_read_does_not_skip_post_arriving_after_snapshot() {
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        let view = std::sync::Arc::new(board.authored("worker"));
        board.post("other".into(), "first".into()).await.unwrap();
        let (snapshot_taken, snapshot) = tokio::sync::oneshot::channel();
        let (resume, posted) = tokio::sync::oneshot::channel();
        let reader = std::sync::Arc::clone(&view);
        let read = tokio::task::spawn_blocking(move || {
            reader.read_snapshot(0, || {
                snapshot_taken.send(()).unwrap();
                posted.blocking_recv().unwrap();
            })
        });
        snapshot.await.unwrap();
        board.post("other".into(), "second".into()).await.unwrap();
        resume.send(()).unwrap();
        let read = read.await.unwrap();
        let unread = view.read_unread().await.unwrap();
        assert_eq!(read.iter().map(|note| note.seq).collect::<Vec<_>>(), [1]);
        assert_eq!(unread.iter().map(|note| note.seq).collect::<Vec<_>>(), [2]);
    }

    #[tokio::test]
    async fn post_assigns_monotonic_sequences_and_read_filters_by_since() {
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        let alice = board.authored("worker 1 (grug)");
        let bob = board.authored("worker 2 (grug2)");

        let first = alice
            .post(String::new(), "config module lives in src/config.js".into())
            .await
            .unwrap();
        assert_eq!(first.seq, 1);
        assert_eq!(first.author, "worker 1 (grug)");

        let second = bob
            .post(String::new(), "using it — wiring the HUD next".into())
            .await
            .unwrap();
        assert_eq!(second.seq, 2);

        // Full history, oldest first.
        let all = board.read(0).await.unwrap();
        assert_eq!(all.iter().map(|n| n.seq).collect::<Vec<_>>(), vec![1, 2]);

        // Incremental poll: only notes strictly after the cursor.
        let fresh = bob.read(1).await.unwrap();
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].seq, 2);
        assert_eq!(fresh[0].author, "worker 2 (grug2)");
    }

    #[tokio::test]
    async fn post_rejects_empty_and_oversized_notes() {
        let board = SharedWaveChannel::new();
        let err = board
            .post("w".to_string(), "   ".to_string())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("empty note"));

        let long = "x".repeat(MAX_NOTE_CHARS + 1);
        let err = board.post("w".to_string(), long).await.unwrap_err();
        assert!(err.to_string().contains("character cap"));
        assert!(board.read(0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn board_rejects_posts_past_the_note_cap() {
        let board = SharedWaveChannel::new();
        for i in 0..MAX_WAVE_NOTES {
            board
                .post(format!("worker {i}"), format!("note {i}"))
                .await
                .unwrap();
        }
        let err = board
            .post("overflow".to_string(), "one too many".to_string())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("full"));
    }

    #[tokio::test]
    async fn operator_note_lands_verbatim_on_every_live_board() {
        // The steering × swarm join: with a wave's board registered, the
        // operator's steered words land verbatim, attributed to the operator
        // — a child polling the board reads exactly what was typed. Each
        // landing reports the wave's run id + index so the gateway can emit
        // a live `swarm.wave_note` event routed to the right run stream.
        let registry = std::sync::Arc::new(WaveBoardRegistry::new());
        let wave_a = std::sync::Arc::new(SharedWaveChannel::new());
        let wave_b = std::sync::Arc::new(SharedWaveChannel::new());
        let _reg_a = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            1,
            "run-1",
            std::sync::Arc::clone(&wave_a),
        );
        let _reg_b = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            2,
            "run-1",
            std::sync::Arc::clone(&wave_b),
        );

        let landings = registry
            .post_operator_note("session-1", "stop using library X — it breaks the build")
            .await;
        assert!(!landings.is_empty(), "the note must land on a live board");
        assert_eq!(landings.len(), 2, "one landing per live wave");
        assert!(landings.iter().all(|l| l.swarm_run_id == "run-1"));
        assert_eq!(landings[0].wave_index, 1);
        assert_eq!(landings[1].wave_index, 2);

        for board in [&wave_a, &wave_b] {
            let notes = board.read(0).await.unwrap();
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].author, OPERATOR_STEER_AUTHOR);
            assert_eq!(
                notes[0].message,
                "stop using library X — it breaks the build"
            );
        }

        // Another session's steer never crosses boards.
        assert!(
            registry
                .post_operator_note("session-2", "no wave here")
                .await
                .is_empty(),
            "a session with no live wave must report no landings"
        );
        assert!(wave_a.read(0).await.unwrap().len() == 1);
    }

    #[tokio::test]
    async fn snapshot_notes_groups_by_wave_in_registration_order() {
        // The operator's read surface: every live board's notes, wave by wave,
        // in post order, labeled by the TRUE wave index (not a registration
        // ordinal) so clients can key the feed against the durable trail —
        // a foreign session stays empty, and a drained wave's board
        // disappears from the snapshot via its registration drop.
        let registry = std::sync::Arc::new(WaveBoardRegistry::new());
        let wave_a = std::sync::Arc::new(SharedWaveChannel::new());
        let wave_b = std::sync::Arc::new(SharedWaveChannel::new());
        let reg_a = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            3,
            "run-1",
            std::sync::Arc::clone(&wave_a),
        );
        let _reg_b = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            4,
            "run-1",
            std::sync::Arc::clone(&wave_b),
        );

        wave_a
            .authored("worker-1")
            .post(String::new(), "claiming src/foo.rs".to_string())
            .await
            .unwrap();
        registry
            .post_operator_note("session-1", "steer: use bar instead")
            .await;

        // A session with no live waves reads as empty — valid state, not error.
        assert!(registry.snapshot_notes("session-2").is_empty());

        let snapshot = registry.snapshot_notes("session-1");
        assert_eq!(snapshot.len(), 2, "both live waves");
        assert_eq!(snapshot[0].wave, 3, "true wave index, not an ordinal");
        assert_eq!(snapshot[0].notes.len(), 2, "sibling note + operator steer");
        assert_eq!(snapshot[0].notes[0].author, "worker-1");
        assert_eq!(snapshot[0].notes[0].message, "claiming src/foo.rs");
        assert_eq!(snapshot[0].notes[1].author, OPERATOR_STEER_AUTHOR);
        assert_eq!(snapshot[1].wave, 4);
        assert_eq!(
            snapshot[1].notes.len(),
            1,
            "wave B holds only the broadcast steer — no sibling notes"
        );
        assert_eq!(snapshot[1].notes[0].author, OPERATOR_STEER_AUTHOR);

        // A drained wave drops out; the remaining wave keeps its own index.
        drop(reg_a);
        let snapshot = registry.snapshot_notes("session-1");
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].wave, 4);
    }

    #[tokio::test]
    async fn dropping_a_registration_unregisters_its_board_only() {
        let registry = std::sync::Arc::new(WaveBoardRegistry::new());
        let wave_a = std::sync::Arc::new(SharedWaveChannel::new());
        let wave_b = std::sync::Arc::new(SharedWaveChannel::new());
        let reg_a = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            1,
            "run-1",
            std::sync::Arc::clone(&wave_a),
        );
        let _reg_b = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            2,
            "run-1",
            std::sync::Arc::clone(&wave_b),
        );

        drop(reg_a); // wave A drained
        assert!(
            !registry
                .post_operator_note("session-1", "still going?")
                .await
                .is_empty(),
            "wave B is still live"
        );
        assert!(
            wave_a.read(0).await.unwrap().is_empty(),
            "the drained wave's board is untouched"
        );
        assert_eq!(wave_b.read(0).await.unwrap().len(), 1);

        // The last wave draining removes the session entry entirely.
        drop(_reg_b);
        assert!(
            registry
                .post_operator_note("session-1", "anyone?")
                .await
                .is_empty(),
            "no live waves left"
        );
    }

    #[tokio::test]
    async fn operator_note_respects_the_board_caps_and_empty_input() {
        let registry = std::sync::Arc::new(WaveBoardRegistry::new());
        let wave = std::sync::Arc::new(SharedWaveChannel::new());
        let _reg = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            1,
            "run-1",
            std::sync::Arc::clone(&wave),
        );

        let oversized = "x".repeat(MAX_NOTE_CHARS + 1);
        assert!(
            registry
                .post_operator_note("session-1", &oversized)
                .await
                .is_empty(),
            "a cap-rejected note reports no landings — the board's caps apply"
        );
        assert!(registry
            .post_operator_note("session-1", "   ")
            .await
            .is_empty());
        assert!(
            registry
                .post_operator_note("never-registered", "hi")
                .await
                .is_empty(),
            "an unknown session reports no landings"
        );
    }

    #[tokio::test]
    async fn a_rejected_note_reports_the_board_reason_not_the_missing_board() {
        // A live board that refuses a note (over the character cap) must not
        // read as "no wave is live": the planner steers with whole task
        // briefs, and a cap rejection reported as an absent board sent it
        // off to stop a healthy wave (live 2027-01-01).
        let registry = std::sync::Arc::new(WaveBoardRegistry::new());
        let wave = std::sync::Arc::new(SharedWaveChannel::new());
        let _reg = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            1,
            "run-1",
            std::sync::Arc::clone(&wave),
        );

        let oversized = "x".repeat(MAX_NOTE_CHARS + 1);
        let report = registry
            .post_note_report("session-1", PLANNER_STEER_AUTHOR, &oversized)
            .await;
        assert!(report.landings.is_empty(), "the note must not land");
        assert_eq!(report.rejections.len(), 1, "{:?}", report.rejections);
        assert!(
            report.rejections[0].contains("character cap"),
            "the reason must name the cap: {:?}",
            report.rejections
        );

        // A session with no live wave carries no rejection — the two states
        // stay distinguishable.
        let none = registry
            .post_note_report("never-registered", PLANNER_STEER_AUTHOR, "hi")
            .await;
        assert!(none.landings.is_empty());
        assert!(none.rejections.is_empty());
    }

    #[tokio::test]
    async fn authored_read_unread_delivers_each_note_once_across_both_paths() {
        // The small-model guarantee: a child that never polls still gets the
        // notes — the runner injects `read_unread` at each iteration
        // boundary, and a tool-side read shares the same cursor, so every
        // note is delivered exactly once no matter which path wins.
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        let view = board.authored("worker 1 (grug)");
        assert_eq!(view.note_count(), 0);

        board
            .authored("worker 2 (grug2)")
            .post(
                String::new(),
                "contract: src/config.js exports load()".into(),
            )
            .await
            .unwrap();
        registry_post_operator_steer(&board).await;

        let first = WaveChannel::read_unread(&view).await.unwrap();
        assert_eq!(first.iter().map(|n| n.seq).collect::<Vec<_>>(), vec![1, 2]);

        // Nothing new — the cursor advanced; no re-delivery.
        let again = WaveChannel::read_unread(&view).await.unwrap();
        assert!(again.is_empty(), "delivered notes must not repeat");

        board
            .authored("worker 3 (grug3)")
            .post(String::new(), "claiming src/hud.js".into())
            .await
            .unwrap();
        let fresh = WaveChannel::read_unread(&view).await.unwrap();
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].seq, 3);
        assert_eq!(view.note_count(), 3);

        // An explicit `read(since)` is a full catch-up: it returns everything
        // above `since` AND advances the cursor past the board's newest.
        let explicit = WaveChannel::read(&view, 0).await.unwrap();
        assert_eq!(explicit.len(), 3);
        let after_explicit = WaveChannel::read_unread(&view).await.unwrap();
        assert!(after_explicit.is_empty());
    }

    #[tokio::test]
    async fn channel_activity_counts_posts_chosen_reads_and_automatic_deliveries() {
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        let alice = board.authored("worker 1 (grug)");
        let bob = board.authored("worker 2 (grug2)");

        alice
            .post(String::new(), "claiming src/a.rs".into())
            .await
            .unwrap();
        alice
            .post(String::new(), "a.rs done, tests green".into())
            .await
            .unwrap();
        bob.post(String::new(), "claiming src/b.rs".into())
            .await
            .unwrap();

        // Alice: one host injection that carries notes, then a tool read and an
        // explicit catch-up. Bob: chose nothing but posting.
        WaveChannel::read_unread_automatic(&alice).await.unwrap();
        WaveChannel::read_unread(&alice).await.unwrap();
        WaveChannel::read(&alice, 0).await.unwrap();

        let activity = board.channel_activity();
        let alice_activity = &activity["worker 1 (grug)"];
        assert_eq!(alice_activity.posts, 2);
        assert_eq!(alice_activity.reads, 2);
        assert_eq!(alice_activity.automatic_deliveries, 1);
        let bob_activity = &activity["worker 2 (grug2)"];
        assert_eq!(bob_activity.posts, 1);
        assert_eq!(bob_activity.reads, 0);
        assert_eq!(bob_activity.automatic_deliveries, 0);

        // Operator steers post through the same pipeline and are tracked
        // under their own label — never a worker's uptake.
        registry_post_operator_steer(&board).await;
        let activity = board.channel_activity();
        assert_eq!(activity[OPERATOR_STEER_AUTHOR].posts, 1);
        assert_eq!(activity["worker 2 (grug2)"].posts, 1);
    }

    #[tokio::test]
    async fn a_caught_up_boundary_poll_is_not_counted_as_a_delivery() {
        // The runner polls at every iteration boundary, so counting the poll
        // reported one "delivery" per turn: a live wave with two notes showed
        // 60 auto-deliveries. Only a boundary that carried notes counts.
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        let alice = board.authored("worker 1 (grug)");

        WaveChannel::read_unread_automatic(&alice).await.unwrap();
        let delivered = board
            .channel_activity()
            .get("worker 1 (grug)")
            .map_or(0, |activity| activity.automatic_deliveries);
        assert_eq!(delivered, 0, "a caught-up boundary delivers nothing");

        alice
            .post(String::new(), "claiming src/a.rs".into())
            .await
            .unwrap();
        WaveChannel::read_unread_automatic(&alice).await.unwrap();
        WaveChannel::read_unread_automatic(&alice).await.unwrap();
        assert_eq!(
            board.channel_activity()["worker 1 (grug)"].automatic_deliveries,
            1,
            "one note, one delivery — the second poll is caught up"
        );
    }

    #[tokio::test]
    async fn channel_activity_is_bounded_by_authors_not_notes() {
        // Drain clones the whole per-author map, so its size must track
        // authors — never how many notes the wave posted.
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        const WORKERS: usize = 8;
        const NOTES_PER_WORKER: usize = 12;
        for index in 1..=WORKERS {
            let view = board.authored(format!("worker {index} (grug)"));
            for note in 0..NOTES_PER_WORKER {
                view.post(String::new(), format!("note {note}"))
                    .await
                    .unwrap();
            }
        }
        assert_eq!(
            board.channel_activity().len(),
            WORKERS,
            "one key per author label, not per note"
        );

        registry_post_operator_steer(&board).await;
        let activity = board.channel_activity();
        assert_eq!(activity.len(), WORKERS + 1, "worker labels + one steer");
        assert_eq!(activity[OPERATOR_STEER_AUTHOR].posts, 1);
    }

    #[tokio::test]
    async fn posting_authors_counts_distinct_workers_and_excludes_the_operator() {
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        assert_eq!(board.posting_authors(), 0, "empty board");

        board
            .authored("worker 1 (grug)")
            .post(String::new(), "claiming src/a.rs".into())
            .await
            .unwrap();
        // A read-only worker never counts — posts are the presence signal.
        let alice = board.authored("worker 1 (grug)");
        WaveChannel::read_unread(&alice).await.unwrap();
        assert_eq!(board.posting_authors(), 1);

        board
            .authored("worker 2 (grug2)")
            .post(String::new(), "claiming src/b.rs".into())
            .await
            .unwrap();
        registry_post_operator_steer(&board).await;
        // Two workers + an operator steer: the steer label never counts as
        // sibling presence.
        assert_eq!(board.posting_authors(), 2);

        // The authored view delegates to the same board answer.
        let bob = board.authored("worker 2 (grug2)");
        assert_eq!(WaveChannel::posting_authors(&bob), 2);
    }

    #[test]
    fn worker_author_label_is_the_shared_bind_and_drain_spelling() {
        // Bind (orchestrator view) and drain (ledger lookup) must produce
        // byte-identical labels or uptake silently records zeros.
        assert_eq!(
            shared::swarm::worker_author_label(3, "grug"),
            "worker 3 (grug)".to_string()
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wave_smoke_journey_bind_post_steer_snapshot_and_uptake() {
        // One wave's whole channel life in a single test — bind, sibling
        // posts, an operator steer, the operator's read snapshot, the
        // exactly-once cursors, and the uptake counters the ledger folds at
        // drain. The pieces are unit-tested apart; this walks them in the
        // order a real wave hits them, so a break in the seams shows up here
        // rather than only in a live run.
        let registry = std::sync::Arc::new(WaveBoardRegistry::new());
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        let registration = WaveRegistration::new(
            std::sync::Arc::clone(&registry),
            "session-1",
            3,
            "run-1",
            std::sync::Arc::clone(&board),
        );

        let alice_label = shared::swarm::worker_author_label(1, "worker-a");
        let bob_label = shared::swarm::worker_author_label(2, "worker-b");
        let alice = board.authored(alice_label.clone());
        let bob = board.authored(bob_label.clone());

        WaveChannel::post(
            &alice,
            String::new(),
            "schema lives in src/schema.rs".to_string(),
        )
        .await
        .unwrap();
        WaveChannel::post(&bob, String::new(), "reading it, migrating now".to_string())
            .await
            .unwrap();

        // The operator steers mid-wave: the note lands on the live board,
        // attributed to the operator — never to a sibling, never to the
        // planner — and carries the wave's true index and run id so the
        // gateway can route its `swarm.wave_note` event.
        let landings = registry
            .post_operator_note("session-1", "keep the public API stable")
            .await;
        assert_eq!(landings.len(), 1, "one landing per live board");
        assert_eq!(
            landings[0].wave_index, 3,
            "the true wave index, not an ordinal"
        );
        assert_eq!(landings[0].swarm_run_id, "run-1");
        assert_eq!(landings[0].note.author, OPERATOR_STEER_AUTHOR);

        // A child's explicit catch-up read sees every note in posting order.
        let seen = WaveChannel::read(&alice, 0).await.unwrap();
        assert_eq!(
            seen.iter().map(|note| note.seq).collect::<Vec<_>>(),
            vec![1, 2, 3],
            "posting order, the operator steer last"
        );

        // The host's automatic delivery hands the same notes to the other
        // child exactly once: the second call has nothing left.
        let delivered = WaveChannel::read_unread_automatic(&bob).await.unwrap();
        assert_eq!(delivered.len(), 3);
        assert!(
            WaveChannel::read_unread_automatic(&bob)
                .await
                .unwrap()
                .is_empty(),
            "the cursor advanced past every delivered note"
        );

        // The operator's read side shows the live wave keyed by its true
        // index with the full note list.
        let snapshot = registry.snapshot_notes("session-1");
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].wave, 3);
        assert_eq!(snapshot[0].notes.len(), 3);

        // The uptake the ledger folds at drain: distinct posting workers (the
        // operator is not one), chosen reads counted per model action, and
        // host deliveries recorded separately from them.
        assert_eq!(board.posting_authors(), 2);
        let activity = board.channel_activity();
        let alice_activity = &activity[&alice_label];
        assert_eq!(alice_activity.posts, 1);
        assert_eq!(alice_activity.reads, 1);
        assert_eq!(alice_activity.automatic_deliveries, 0);
        let bob_activity = &activity[&bob_label];
        assert_eq!(bob_activity.posts, 1);
        assert_eq!(bob_activity.reads, 0, "automatic deliveries are not uptake");
        // One boundary carried the three notes; the caught-up poll after it
        // carries none and is not a delivery.
        assert_eq!(bob_activity.automatic_deliveries, 1);

        // Draining the wave unregisters its board: the operator's snapshot
        // empties and a later steer lands nowhere.
        drop(registration);
        assert!(registry.snapshot_notes("session-1").is_empty());
        assert!(registry
            .post_operator_note("session-1", "too late")
            .await
            .is_empty());
    }

    /// A repeatable probe: the catch-up storm a
    /// full board inflicts when every child polls at its first iteration
    /// boundary, then the steady-state poll once everyone is caught up.
    /// Timings print under `--nocapture`; the assertions are sanity bounds,
    /// not a CI timing gate.
    #[tokio::test]
    async fn full_board_catch_up_poll_cost_is_recorded() {
        // 64 children is the fleet ceiling (`max_workers <= 64`); a board at
        // its `MAX_WAVE_NOTES` cap is the worst case a wave can hold.
        const CHILDREN: usize = 64;
        let board = std::sync::Arc::new(SharedWaveChannel::new());
        let payload = "x".repeat(200);
        for i in 0..MAX_WAVE_NOTES {
            board
                .post_inner(format!("worker {i}"), format!("note {i}: {payload}"))
                .await
                .unwrap();
        }
        assert_eq!(board.notes_since(1000).len(), 24);
        assert!(board.notes_since(u64::MAX).is_empty());
        let children: Vec<_> = (0..CHILDREN)
            .map(|i| board.authored(format!("worker {i}")))
            .collect();

        // First boundary: every child fully behind — the board cloned whole
        // for each of them.
        let catch_up = std::time::Instant::now();
        for child in &children {
            assert_eq!(child.read_unread().await.unwrap().len(), MAX_WAVE_NOTES);
        }
        let catch_up = catch_up.elapsed();

        // Steady state: everyone caught up — the cursor filter clones nothing.
        let steady = std::time::Instant::now();
        for child in &children {
            assert!(child.read_unread().await.unwrap().is_empty());
        }
        let steady = steady.elapsed();

        println!(
            "catch-up storm: {catch_up:?} total, {:?} per poll \
             ({CHILDREN} children x {MAX_WAVE_NOTES} notes)",
            catch_up / CHILDREN as u32
        );
        println!(
            "steady state: {steady:?} total, {:?} per poll",
            steady / CHILDREN as u32
        );
        assert!(catch_up < std::time::Duration::from_secs(5));
        assert!(steady < std::time::Duration::from_secs(1));
    }

    /// Post through the registry-shaped operator path without a registry:
    /// the steer author label is what matters to the cursor test.
    async fn registry_post_operator_steer(board: &std::sync::Arc<SharedWaveChannel>) {
        board
            .post_inner(
                OPERATOR_STEER_AUTHOR.to_string(),
                "steer: avoid panics".into(),
            )
            .await
            .unwrap();
    }
}
