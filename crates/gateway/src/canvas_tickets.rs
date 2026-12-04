//! Canvas artifact tickets — the credential that lets a generated document be
//! *loaded* by the Canvas panel's iframe rather than inlined into it.
//!
//! The panel renders generated HTML in an origin-null sandboxed iframe
//! (`sandbox="allow-scripts"`). An origin-null frame inherits the app's CSP,
//! whose `script-src 'self'` carries no `https:` source, so a generated page
//! cannot load a remote library — a three.js scene renders only when the model
//! inlines the whole library into the document. Serving the artifact as a real
//! loopback document instead gives it its own origin and its own policy (see
//! `http::canvas::get_canvas_artifact_document`), which is what makes remote
//! libraries work.
//!
//! That document must stay off the gateway's own origin: the paired-phone web
//! UI keeps the gateway token in `localStorage` there, so a generated page
//! sharing that origin could read it. The frame therefore stays `sandbox`ed
//! (opaque origin — no storage, no same-origin API access) and this ticket is
//! the only thing between a local process and the artifact bytes: a 256-bit
//! random value, minted per tab, gateway memory only.

use base64::Engine as _;
use rand::RngCore;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Cap on live tickets. `[canvas] tab_retention` caps a session at 32 tabs by
/// default, so this covers many sessions; eviction is oldest-first, and a
/// missed ticket self-heals on the next tab-snapshot read (the desktop mints
/// from the snapshot it renders from).
const MAX_TICKETS: usize = 1024;

/// How long a ticket may sit unused before it stops resolving. The ticket
/// rides the artifact URL — it is a bearer capability for exactly one
/// document — so its lifetime bounds what a leaked URL is worth: a pane left
/// open keeps working (each load refreshes the clock) while an idle, copied,
/// or logged-out URL dies after half an hour instead of living until the tab
/// closes or the gateway restarts. A pane whose URL died re-enters the
/// snapshot path, which mints fresh (the desktop already treats a dead
/// artifact URL as the wait state).
const TICKET_IDLE_TTL: Duration = Duration::from_secs(30 * 60);

/// What a ticket is allowed to serve.
///
/// `Tab` is the original shape: the one artifact the tab holds (a canvas-dir
/// document). `Cell` is a benchmark artifact that imports its neighbours — a
/// `pagoda.html` importing `./fixtures/…/vendor/three.module.js` — so the
/// ticket names the cell's captured directory and the page inside it, and the
/// document route serves that page plus any sibling under the same directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArtifactScope {
    Tab,
    Cell {
        dir: std::path::PathBuf,
        page: String,
    },
}

/// Per-tab artifact tickets, gateway memory only — a restart invalidates every
/// ticket, and the desktop re-reads the tab snapshot that carries fresh ones.
pub(crate) struct CanvasTickets {
    inner: Mutex<Inner>,
    ttl: Duration,
}

#[derive(Default)]
struct Inner {
    /// token → (session_id, tab_id, scope, last used).
    by_token: HashMap<String, (String, String, ArtifactScope, Instant)>,
    /// The scope each tab asked for, so a re-mint reuses it.
    by_tab: HashMap<(String, String), ArtifactScope>,
    /// Mint order, oldest first, for bounded eviction.
    order: VecDeque<String>,
}

impl CanvasTickets {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            ttl: TICKET_IDLE_TTL,
        }
    }

    /// The ticket for one artifact tab, minted on first ask. Re-asking
    /// returns the same ticket while it is unexpired, so a re-rendered panel
    /// reuses the URL it already built (the iframe's `src` is compared by
    /// value to decide a rebuild); an expired ticket mints fresh, which
    /// changes the `src` and reloads the pane onto a live credential.
    pub fn mint(&self, session_id: &str, tab_id: &str) -> String {
        self.mint_with(session_id, tab_id, ArtifactScope::Tab)
    }

    /// A ticket for a benchmark cell's document: the page plus anything it
    /// imports from the same captured directory (`./fixtures/…/vendor/…`).
    pub fn mint_for_cell(
        &self,
        session_id: &str,
        tab_id: &str,
        dir: std::path::PathBuf,
        page: String,
    ) -> String {
        self.mint_with(session_id, tab_id, ArtifactScope::Cell { dir, page })
    }

    fn mint_with(&self, session_id: &str, tab_id: &str, scope: ArtifactScope) -> String {
        let mut inner = self.lock();
        inner
            .by_tab
            .insert((session_id.to_string(), tab_id.to_string()), scope.clone());
        if let Some((token, entry)) = inner
            .by_token
            .iter_mut()
            .find(|(_, tab)| tab.0 == session_id && tab.1 == tab_id)
        {
            if entry.3.elapsed() <= self.ttl && entry.2 == scope {
                return token.clone();
            }
            // Expired or re-scoped: drop it and fall through to a fresh mint,
            // so a snapshot re-render never carries a dead URL forward.
            let token = token.clone();
            inner.by_token.remove(&token);
            inner.order.retain(|candidate| candidate != &token);
        }
        let mut buf = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut buf);
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf);
        inner.by_token.insert(
            token.clone(),
            (
                session_id.to_string(),
                tab_id.to_string(),
                scope,
                Instant::now(),
            ),
        );
        inner.order.push_back(token.clone());
        while inner.order.len() > MAX_TICKETS {
            if let Some(oldest) = inner.order.pop_front() {
                inner.by_token.remove(&oldest);
            }
        }
        token
    }

    /// Resolve a ticket to the tab it was minted for, refreshing its idle
    /// clock — an artifact pane that is actually being loaded never expires.
    /// A ticket names exactly one tab, so a leaked URL can never be re-pointed
    /// at another artifact.
    /// The ticket plus the scope it was minted for — the document route needs
    /// the cell directory to serve a page's sibling imports.
    pub fn resolve_scoped(&self, token: &str) -> Option<(String, String, ArtifactScope)> {
        let mut inner = self.lock();
        let expired = matches!(
            inner.by_token.get(token),
            Some((_, _, _, used)) if used.elapsed() > self.ttl
        );
        if expired {
            inner.by_token.remove(token);
            inner.order.retain(|candidate| candidate != token);
            return None;
        }
        inner
            .by_token
            .get_mut(token)
            .map(|(session_id, tab_id, scope, used)| {
                *used = Instant::now();
                (session_id.clone(), tab_id.clone(), scope.clone())
            })
    }

    /// Drop a tab's ticket (close/clear) so its URL stops serving. A ticket
    /// that was never minted is the quiet case.
    pub fn revoke(&self, session_id: &str, tab_id: &str) {
        let mut inner = self.lock();
        inner
            .by_tab
            .remove(&(session_id.to_string(), tab_id.to_string()));
        let token = inner
            .by_token
            .iter()
            .find(|(_, tab)| tab.0 == session_id && tab.1 == tab_id)
            .map(|(token, _)| token.clone());
        if let Some(token) = token {
            inner.by_token.remove(&token);
            inner.order.retain(|candidate| candidate != &token);
        }
    }

    /// A panic in another thread must not take artifact serving down for the
    /// rest of the process — the map is plain data and the guard only ever
    /// covers map mutation, so a poisoned lock is recoverable.
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// A shortened window, so expiry is observable in tests without waiting
    /// on the 30-minute production value.
    #[cfg(test)]
    pub(crate) fn with_ttl(ttl: Duration) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            ttl,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ticket's session + tab, without the scope — most ticket assertions
    /// are about identity, and only the document route cares what was scoped.
    fn resolve(tickets: &CanvasTickets, token: &str) -> Option<(String, String)> {
        tickets
            .resolve_scoped(token)
            .map(|(session_id, tab_id, _scope)| (session_id, tab_id))
    }

    #[test]
    fn mint_is_stable_per_tab_and_distinct_across_tabs() {
        let tickets = CanvasTickets::new();
        let first = tickets.mint("s1", "t1");
        assert_eq!(
            tickets.mint("s1", "t1"),
            first,
            "a re-render must reuse the ticket it already put in the iframe src"
        );
        let second = tickets.mint("s1", "t2");
        assert_ne!(first, second);
        // 32 random bytes, URL-safe base64 without padding.
        assert_eq!(first.len(), 43);
    }

    #[test]
    fn resolve_names_exactly_the_minted_tab() {
        let tickets = CanvasTickets::new();
        let token = tickets.mint("s1", "t1");
        assert_eq!(
            resolve(&tickets, &token),
            Some(("s1".to_string(), "t1".to_string()))
        );
        assert_eq!(resolve(&tickets, "not-a-ticket"), None);
    }

    #[test]
    fn a_cell_ticket_carries_the_directory_it_may_serve() {
        // A benchmark page imports its vendored library from the same captured
        // directory, so the ticket — not the URL — names what may be read.
        let tickets = CanvasTickets::new();
        let dir = std::path::PathBuf::from("/tmp/cell");
        let token = tickets.mint_for_cell("s1", "t1", dir.clone(), "pagoda.html".to_string());
        match tickets.resolve_scoped(&token) {
            Some((session, tab, ArtifactScope::Cell { dir: scoped, page })) => {
                assert_eq!((session.as_str(), tab.as_str()), ("s1", "t1"));
                assert_eq!(scoped, dir);
                assert_eq!(page, "pagoda.html");
            }
            other => panic!("expected a cell scope, got {other:?}"),
        }
        // A plain tab still resolves as `Tab` — the allowance is opt-in.
        let plain = tickets.mint("s1", "t2");
        assert_eq!(
            tickets.resolve_scoped(&plain),
            Some(("s1".to_string(), "t2".to_string(), ArtifactScope::Tab))
        );
    }

    #[test]
    fn revoke_stops_serving_the_tab_it_closed() {
        let tickets = CanvasTickets::new();
        let token = tickets.mint("s1", "t1");
        let other = tickets.mint("s2", "t9");
        tickets.revoke("s1", "t1");
        assert_eq!(resolve(&tickets, &token), None);
        assert_eq!(
            resolve(&tickets, &other),
            Some(("s2".to_string(), "t9".to_string())),
            "revoking one tab must not disturb another session's ticket"
        );
        // Revoking an unknown tab is the quiet case.
        tickets.revoke("s9", "nope");
    }

    #[test]
    fn an_expired_ticket_stops_resolving_and_mints_fresh() {
        let tickets = CanvasTickets::with_ttl(Duration::from_millis(120));
        let stale = tickets.mint("s1", "t1");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            resolve(&tickets, &stale),
            None,
            "a leaked URL past its idle window must stop serving"
        );
        let fresh = tickets.mint("s1", "t1");
        assert_ne!(
            fresh, stale,
            "a snapshot re-render past the window must carry a live credential, not the dead one"
        );
        assert!(resolve(&tickets, &fresh).is_some());
    }

    #[test]
    fn each_load_refreshes_the_idle_clock() {
        let tickets = CanvasTickets::with_ttl(Duration::from_millis(240));
        let token = tickets.mint("s1", "t1");
        // Two loads inside the window; the second lands past the original
        // expiry but the sliding clock keeps the ticket alive.
        std::thread::sleep(Duration::from_millis(150));
        assert!(resolve(&tickets, &token).is_some());
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            resolve(&tickets, &token).is_some(),
            "an artifact pane that is actually being loaded must never expire mid-use"
        );
    }

    #[test]
    fn eviction_is_bounded_and_drops_the_oldest() {
        let tickets = CanvasTickets::new();
        let mut minted = Vec::new();
        for index in 0..(MAX_TICKETS + 8) {
            minted.push(tickets.mint("s1", &format!("t{index}")));
        }
        assert_eq!(
            resolve(&tickets, &minted[0]),
            None,
            "the oldest ticket is evicted past the cap"
        );
        assert!(
            resolve(&tickets, minted.last().unwrap()).is_some(),
            "the newest ticket survives eviction"
        );
        assert_eq!(tickets.lock().by_token.len(), MAX_TICKETS);
    }
}
