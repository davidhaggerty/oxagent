//! Remote-peer activity: which non-loopback addresses have authenticated, and
//! when they were last seen.
//!
//! The desktop's pairing modal needs to know a scanned QR turned into a live
//! device. Nothing else can tell it: the pairing link carries its token in the
//! URL *fragment*, which the browser never sends, so the served shell says
//! nothing about who opened it. The first authenticated request from a
//! non-loopback peer IS the pairing — so that is what gets recorded, at the
//! auth gate every protected route already passes through.

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// One address seen, with the time of its most recent authenticated request.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PairingEvent {
    /// Epoch milliseconds — the shape a client compares against its own clock.
    pub at: i64,
    pub ip: String,
}

/// Bounded in-memory record of the remote peers that authenticated against
/// this gateway. One entry per address, newest last: a peer's later requests
/// refresh its timestamp rather than appending a row, so an afternoon of
/// remote use is still one entry. Process-local on purpose — the modal asks
/// about *this* gateway process, and a restart is what invalidates a pairing
/// anyway.
#[derive(Default)]
pub(crate) struct PairingActivity {
    events: Mutex<VecDeque<PairingEvent>>,
}

/// The ring keeps the newest addresses; the modal reads the tail.
const MAX_EVENTS: usize = 32;

impl PairingActivity {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a successful authentication from `peer`, returning that
    /// address's updated event.
    ///
    /// Loopback is this Mac talking to itself — the desktop app, the CLI, the
    /// pairing modal's own polling — and never a paired device, so it is
    /// rejected before the lock, which keeps the common case lock-free.
    pub fn record(&self, peer: SocketAddr) -> Option<PairingEvent> {
        let ip = normalize(peer.ip());
        if ip.is_loopback() {
            return None;
        }
        let ip = ip.to_string();
        let mut events = self
            .events
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(index) = events.iter().position(|event| event.ip == ip) {
            let mut event = events
                .remove(index)
                .expect("index came from position() on the same deque");
            event.at = epoch_millis();
            let updated = event.clone();
            events.push_back(event);
            return Some(updated);
        }
        let event = PairingEvent {
            at: epoch_millis(),
            ip,
        };
        events.push_back(event.clone());
        while events.len() > MAX_EVENTS {
            events.pop_front();
        }
        Some(event)
    }

    /// Every recorded address whose most recent request is strictly newer than
    /// `since_ms` (epoch ms), oldest first. A client that wants "what happened
    /// since I started watching" passes its own start time and ignores the
    /// rest.
    pub fn since(&self, since_ms: i64) -> Vec<PairingEvent> {
        let events = self
            .events
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        events
            .iter()
            .filter(|event| event.at > since_ms)
            .cloned()
            .collect()
    }

    /// Every recorded address, oldest first — the modal's "last paired"
    /// context while it waits.
    pub fn all(&self) -> Vec<PairingEvent> {
        self.since(i64::MIN)
    }
}

/// Collapse an IPv4-mapped IPv6 address (`::ffff:192.168.1.20`, what a
/// dual-stack listener reports for a v4 client) onto its v4 spelling, so one
/// device stays one entry.
fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        IpAddr::V4(_) => ip,
    }
}

/// Milliseconds since the Unix epoch, saturating at 0 for a clock set before
/// 1970 (the value only ever feeds a `>` comparison).
fn epoch_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(ip: &str, port: u16) -> SocketAddr {
        SocketAddr::new(ip.parse().expect("test peer is an IP"), port)
    }

    #[test]
    fn loopback_peers_are_never_recorded() {
        let activity = PairingActivity::new();
        assert_eq!(activity.record(peer("127.0.0.1", 51000)), None);
        assert_eq!(activity.record(peer("::1", 51001)), None);
        assert!(activity.all().is_empty());
    }

    #[test]
    fn a_peer_records_once_and_then_refreshes_in_place() {
        let activity = PairingActivity::new();
        activity
            .record(peer("192.168.1.20", 51000))
            .expect("recorded");
        let first = activity.all();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].ip, "192.168.1.20");

        // A burst of follow-up requests (what a freshly paired client sends)
        // is one address, still one entry.
        for _ in 0..5 {
            activity
                .record(peer("192.168.1.20", 51001))
                .expect("recorded");
        }
        let after = activity.all();
        assert_eq!(after.len(), 1);
        assert!(after[0].at >= first[0].at);
    }

    #[test]
    fn ipv4_mapped_ipv6_collapses_onto_the_v4_address() {
        let activity = PairingActivity::new();
        activity
            .record(peer("192.168.1.20", 51000))
            .expect("recorded");
        activity
            .record(peer("::ffff:192.168.1.20", 51001))
            .expect("recorded");
        let events = activity.all();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].ip, "192.168.1.20");
    }

    #[test]
    fn since_filters_to_strictly_newer_events() {
        let activity = PairingActivity::new();
        let event = activity.record(peer("10.0.0.5", 51000)).expect("recorded");
        assert_eq!(activity.since(event.at), Vec::new());
        assert_eq!(activity.since(event.at - 1), vec![event]);
    }

    #[test]
    fn the_ring_is_capped_and_drops_the_oldest_addresses() {
        let activity = PairingActivity::new();
        for index in 0..MAX_EVENTS + 8 {
            let ip = format!("10.0.1.{}", index % 250 + 1);
            activity
                .record(SocketAddr::new(ip.parse().expect("ip"), 51000))
                .expect("recorded");
        }
        let events = activity.all();
        assert_eq!(events.len(), MAX_EVENTS);
        // The newest address is still present; the oldest ones aged out
        // (MAX_EVENTS + 8 were recorded, so the first eight are gone).
        assert!(events.iter().any(|event| event.ip == "10.0.1.40"));
        assert!(!events.iter().any(|event| event.ip == "10.0.1.8"));
        assert!(!events.iter().any(|event| event.ip == "10.0.1.1"));
    }
}
