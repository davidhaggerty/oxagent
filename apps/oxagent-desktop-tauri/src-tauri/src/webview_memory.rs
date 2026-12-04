//! Per-process memory footprint for the shell's own WebKit helpers — the
//! curve the next webview-memory regression arrives with.
//!
//! The 2026-09-20 webview RAM work (PR #1130) ended with a recycle valve and
//! a `vmmap` histogram taken by hand, because nothing on disk recorded memory:
//! the growth was visible only while a human watched Activity Monitor. The fd
//! side already answers this shape with `fd-telemetry.log`; this is the same
//! instrument for footprint — a 60s sampler over the WebKit XPC processes,
//! plus a marker line whenever the recycle fires, so the drain points are in
//! the same file as the curve they explain.
//!
//! **Attribution.** A WebContent process is not a child of the app: WebKit
//! spawns it through launchd (observed `ppid=1` on macOS 26), so parentage
//! cannot say which one belongs to this window, and the public API exposes no
//! process id for a `WKWebView`'s content process. The sampler therefore
//! records **every** WebKit helper it finds, with pid and process age, and
//! the recycle marker supplies the join: the WebContent pid that appears right
//! after a `recycle` line is this app's. With one app running that is the only
//! WebContent on the machine anyway; with several, the marker removes the
//! ambiguity after the first drain. The recycle valve needs a machine-readable
//! version of the same judgment, so
//! [`app_webcontent_footprint_bytes`] attributes by boot age instead: the
//! largest WebContent spawned at or after this shell's boot is "our"
//! renderer's footprint, with the trade-off documented there.
//!
//! **Footprint** is `ri_phys_footprint` from `proc_pid_rusage` — the number
//! Activity Monitor shows and the one the memprobe harness measured with
//! `top -l 1 -stats mem`, not the resident size `ps` reports.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::gateway_log::GatewayLogWriter;

/// Roll-over threshold for `webview-memory.log`. One sample is ~120 bytes, so
/// 256 KiB holds weeks of 60s samples — enough to see a slow climb and the
/// drains around it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const WEBVIEW_MEMORY_LOG_MAX_BYTES: u64 = 256 * 1024;

/// The footprint cadence. Slower than the fd sampler's is tempting (memory
/// moves slower than descriptors), but the curve has to show a recycle
/// rebound — a drain and the climb that follows it — so it matches.
pub(crate) const WEBVIEW_MEMORY_SAMPLE_INTERVAL: Duration = Duration::from_secs(60);

/// The process-wide sink, opened once by the sampler's spawn. The recycle
/// marker writes through the same handle, so a drain lands in the file the
/// curve is in — and a marker before the file exists is dropped rather than
/// creating a second writer.
/// The macOS sampler's sink, and the two helpers that compose its line: the
/// Linux/Windows shell runs no sampler yet, so these are dead code there.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
static WEBVIEW_MEMORY_LOG: OnceLock<Mutex<GatewayLogWriter>> = OnceLock::new();

/// The sampler's most recent readings, published for
/// [`app_webcontent_footprint_bytes`]: the frontend's 60 s recycle poll used
/// to run a second full process-table scan identical to the sampler's own
/// (F-DP-32). `None` until the sampler's first tick; the wall-clock stamp
/// bounds staleness so a stalled sampler degrades to the live scan.
static LAST_SAMPLED_READINGS: Mutex<Option<(u128, Vec<WebProcessReading>)>> = Mutex::new(None);

/// Readings older than twice the sampling interval stop serving the recycle
/// poll — the curve's cadence is the reason the cache exists, and a sampler
/// that has stopped sampling should not freeze the recycle valve's view.
const LAST_SAMPLED_MAX_AGE_MS: u128 = 2 * WEBVIEW_MEMORY_SAMPLE_INTERVAL.as_millis();

/// One WebKit helper process, as the sampler sees it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct WebProcessReading {
    /// Process id.
    pub pid: i32,
    /// Which WebKit helper: `webcontent`, `gpu`, `networking`, or `other`.
    pub kind: &'static str,
    /// Physical footprint in bytes — Activity Monitor's "Memory" column.
    pub footprint_bytes: u64,
    /// Seconds since the process started, or `None` when the platform exposes
    /// no start time. The discriminator that makes the recycle join work: a
    /// fresh WebContent after a drain is seconds old while its neighbours are
    /// hours old.
    pub age_seconds: Option<u64>,
}

/// One sample's readings plus the failure counters the line format reports.
///
/// The 2026-09-23 balloon hour taught the difference the hard way: the curve
/// that should have shown a 4 GB WebContent climbing read `webkit=none` for a
/// full hour because a kernel error was indistinguishable from "nothing
/// running", and a helper whose own rusage lookup failed vanished from the
/// line with no trace. Both states are now explicit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebProcessSample {
    /// Every helper resolved this sample, largest footprint first.
    pub readings: Vec<WebProcessReading>,
    /// The process table itself could not be read (even after one retry).
    /// Distinct from "zero helpers running", which is an ordinary state.
    pub enumeration_failed: bool,
    /// Helpers identified by path whose footprint lookup still failed after
    /// one retry. Each one is a hole in the curve exactly where a regression
    /// would sit.
    pub dropped: usize,
}

/// Sample every WebKit helper process on the machine. Empty where the
/// platform exposes neither a process table nor footprints; failures land in
/// [`WebProcessSample`]'s error fields instead of masquerading as "nothing
/// running".
pub fn web_process_sample() -> WebProcessSample {
    let mut sample = platform::web_process_sample();
    sample
        .readings
        .sort_by_key(|reading| std::cmp::Reverse(reading.footprint_bytes));
    sample
}

/// Footprint of the largest WebContent process spawned at or after this
/// shell's boot — the attribution proxy for "this app's renderer".
///
/// WebKit spawns WebContent through launchd (`ppid=1`), and neither the
/// public API nor the BSD/rusage interfaces expose which helper belongs to
/// which app, so exact attribution is unavailable. Boot-age is the honest
/// approximation: helpers older than this shell are some other app's and are
/// excluded; helpers younger are overwhelmingly this app's, because the
/// common machine runs one WebKit app. A false positive (another app
/// spawning a multi-GB helper after this shell booted) costs one quiescent
/// reload; a false negative leaves the balloon in place — so the filter
/// admits rather than excludes. `None` where nothing qualifies or the
/// platform exposes no ages.
pub fn app_webcontent_footprint_bytes() -> Option<u64> {
    let own_age = platform::start_seconds_ago(std::process::id() as i32)?;
    // Serve the sampler's last scan when it is fresh (F-DP-32): the recycle
    // poll's cadence already matches the sampler's, so a cached reading is
    // exactly as current as the previous live-scan behavior, without the
    // second sweep. Scan live only where the cache is empty or stale.
    if let Ok(guard) = LAST_SAMPLED_READINGS.lock() {
        if let Some((sampled_at_ms, readings)) = guard.as_ref() {
            let age_ms = crate::diagnostics::now_unix_ms() as u128 - *sampled_at_ms;
            if age_ms <= LAST_SAMPLED_MAX_AGE_MS {
                return app_webcontent_footprint_for_age(own_age, readings);
            }
        }
    }
    app_webcontent_footprint_for_age(own_age, &web_process_sample().readings)
}

/// [`app_webcontent_footprint_bytes`] over pre-gathered readings — the pure
/// selection half, so the boot-age rule is testable without a live process
/// table. Helpers older than the shell by more than
/// [`BOOT_AGE_SLACK_SECONDS`] are excluded; the slack covers sampling jitter
/// around the boot instant.
fn app_webcontent_footprint_for_age(
    own_age_seconds: u64,
    readings: &[WebProcessReading],
) -> Option<u64> {
    readings
        .iter()
        .filter(|reading| reading.kind == "webcontent")
        .filter(|reading| {
            reading
                .age_seconds
                .is_some_and(|age| age <= own_age_seconds.saturating_add(BOOT_AGE_SLACK_SECONDS))
        })
        .map(|reading| reading.footprint_bytes)
        .max()
}

/// Sampling jitter allowed around "spawned at or after this shell's boot".
const BOOT_AGE_SLACK_SECONDS: u64 = 5;

/// This shell's own footprint in bytes — the baseline the WebKit helpers are
/// read against (`None` where the platform exposes no footprint).
#[cfg(target_os = "macos")]
pub fn own_footprint_bytes() -> Option<u64> {
    platform::footprint_bytes(std::process::id() as i32)
}

/// One telemetry line: timestamp, this shell's own footprint, then every WebKit
/// helper as `kind:pid=bytes@ages`. The pid is the load-bearing field — it is
/// what the recycle marker is joined on — and the age separates the app's
/// fresh WebContent after a drain from its neighbours. `key=value` shape,
/// matching `fd-telemetry.log` so the files read alike.
///
/// The helper field has three states that must never blur: `webkit=<helpers>`
/// is a real reading, `webkit=none` means the table was read and genuinely
/// held no helpers, and `webkit=error` means the table could not be read —
/// the state that spent the 2026-09-23 balloon hour writing `webkit=none`
/// over a live 4 GB helper. `dropped=N` appends when identified helpers
/// failed their footprint lookup, so a hole in the curve is itself visible.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn webview_memory_sample_line(
    now_unix_ms: u64,
    app: Option<(i32, u64)>,
    sample: &WebProcessSample,
) -> String {
    let app_field = app
        .map(|(pid, bytes)| format!("app:{pid}={bytes}"))
        .unwrap_or_else(|| "app:unknown".to_string());
    let helpers = sample
        .readings
        .iter()
        .map(|reading| match reading.age_seconds {
            Some(age) => format!(
                "{}:{}={}@{}s",
                reading.kind, reading.pid, reading.footprint_bytes, age
            ),
            None => format!(
                "{}:{}={}",
                reading.kind, reading.pid, reading.footprint_bytes
            ),
        })
        .collect::<Vec<_>>()
        .join(" ");
    let helpers_field = if !helpers.is_empty() {
        format!(" webkit={helpers}")
    } else if sample.enumeration_failed {
        " webkit=error".to_string()
    } else {
        " webkit=none".to_string()
    };
    let dropped_field = if sample.dropped > 0 {
        format!(" dropped={}", sample.dropped)
    } else {
        String::new()
    };
    format!(
        "{}Z {app_field}{helpers_field}{dropped_field}\n",
        crate::diagnostics::format_utc(now_unix_ms)
    )
}

/// Spawn the footprint sampler: one baseline sample immediately, then one per
/// [`WEBVIEW_MEMORY_SAMPLE_INTERVAL`], appended to
/// `<config_dir>/webview-memory.log`. The thread never touches shared state
/// and dies with the process.
///
/// macOS only: it is the platform whose renderer is out-of-process and whose
/// footprint the recycle valve is about, and the only one this module can
/// measure. Elsewhere the spawn is a no-op rather than a file of `unknown`
/// lines — the fd sampler's "skip, never fabricate" rule.
#[cfg(target_os = "macos")]
pub(crate) fn spawn_webview_memory_sampler(config_dir: PathBuf) {
    // First call wins, matching `init_shell_log`: the sink's path is decided
    // once at boot, and a second sampler would split the curve across files.
    let _ = WEBVIEW_MEMORY_LOG.set(Mutex::new(GatewayLogWriter::with_max_bytes(
        config_dir.join("webview-memory.log"),
        WEBVIEW_MEMORY_LOG_MAX_BYTES,
    )));
    std::thread::spawn(move || loop {
        let now_ms = crate::diagnostics::now_unix_ms();
        let sample = web_process_sample();
        let line = webview_memory_sample_line(
            now_ms,
            own_footprint_bytes().map(|bytes| (std::process::id() as i32, bytes)),
            &sample,
        );
        if let Ok(mut guard) = LAST_SAMPLED_READINGS.lock() {
            *guard = Some((u128::from(now_ms), sample.readings.clone()));
        }
        append(&line);
        std::thread::sleep(WEBVIEW_MEMORY_SAMPLE_INTERVAL);
    });
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn spawn_webview_memory_sampler(_config_dir: PathBuf) {}

/// Append one line to the telemetry sink. Best-effort by contract: telemetry
/// never breaks the path that produced the reading.
#[cfg(target_os = "macos")]
fn append(line: &str) {
    if let Some(sink) = WEBVIEW_MEMORY_LOG.get() {
        if let Ok(mut writer) = sink.lock() {
            writer.append(line.as_bytes());
        }
    }
}

/// Append a drain marker to the same file the sampler writes, so a recycle is
/// legible in the curve instead of being inferred from a step down. Called
/// from the recycle path, before the process is replaced.
#[cfg(target_os = "macos")]
pub(crate) fn note_recycle() {
    append(&format!(
        "{}Z recycle=fired (WebContent process replaced; the next sample's webcontent pid is the new one)\n",
        crate::diagnostics::format_utc(crate::diagnostics::now_unix_ms())
    ));
}

#[cfg(target_os = "macos")]
mod platform {
    use super::WebProcessReading;

    /// `proc_listpids` wants a buffer; start here and grow to what it reports,
    /// so a machine with thousands of processes is not truncated.
    const INITIAL_PID_CAPACITY: usize = 4096;

    pub(super) fn web_process_sample() -> super::WebProcessSample {
        let own_pid = std::process::id() as i32;
        // One retry on a failed table read: the enumeration call transiently
        // errors under memory pressure — exactly the conditions the curve
        // exists to observe — and a single retry covers the hiccup without
        // making the sampler synchronous.
        let pids = pids().or_else(pids);
        let enumeration_failed = pids.is_none();
        let mut dropped = 0usize;
        let mut readings = Vec::new();
        for pid in pids.unwrap_or_default() {
            if pid <= 0 || pid == own_pid {
                continue;
            }
            // A path lookup that still fails after a retry cannot be
            // classified — most such pids are processes that exited between
            // enumeration and lookup, so they are skipped uncounted rather
            // than inflating the dropped count with ordinary churn.
            let Some(path) = executable_path(pid).or_else(|| executable_path(pid)) else {
                continue;
            };
            let Some(kind) = helper_kind(&path) else {
                continue;
            };
            // A helper whose footprint still fails after a retry is counted:
            // it is a named hole in the curve, the state that hid this app's
            // own 4 GB WebContent from its own telemetry.
            let Some(footprint_bytes) = footprint_bytes(pid).or_else(|| footprint_bytes(pid))
            else {
                dropped += 1;
                continue;
            };
            readings.push(WebProcessReading {
                pid,
                kind,
                footprint_bytes,
                age_seconds: start_seconds_ago(pid),
            });
        }
        super::WebProcessSample {
            readings,
            enumeration_failed,
            dropped,
        }
    }

    /// Which WebKit helper this executable is, or `None` for anything else.
    /// Matched on the XPC service bundle name, which is stable across the
    /// Development/release spellings and macOS versions.
    pub(super) fn helper_kind(path: &str) -> Option<&'static str> {
        const HELPERS: [(&str, &str); 3] = [
            ("com.apple.WebKit.WebContent.xpc", "webcontent"),
            ("com.apple.WebKit.GPU.xpc", "gpu"),
            ("com.apple.WebKit.Networking.xpc", "networking"),
        ];
        HELPERS
            .iter()
            .find(|(bundle, _)| path.contains(bundle))
            .map(|(_, kind)| *kind)
    }

    /// The process table, or `None` when the kernel refused the read. The
    /// distinction is load-bearing: `proc_listallpids` returns 0 for a
    /// genuinely empty table and negative for an error, and conflating them
    /// (the old `written <= 0`) let one failed read impersonate a machine
    /// with no WebKit helpers at all.
    fn pids() -> Option<Vec<i32>> {
        let mut capacity = INITIAL_PID_CAPACITY;
        loop {
            let mut buffer = vec![0i32; capacity];
            let bytes = capacity * std::mem::size_of::<i32>();
            let written = unsafe {
                libc::proc_listallpids(
                    buffer.as_mut_ptr().cast::<libc::c_void>(),
                    bytes as libc::c_int,
                )
            };
            if written < 0 {
                return None;
            }
            let count = written as usize / std::mem::size_of::<i32>();
            // A full buffer means the table may have grown past it: retry
            // larger (the call reports the bytes it wrote, not the pid count).
            if count >= capacity {
                capacity *= 2;
                continue;
            }
            buffer.truncate(count);
            buffer.retain(|pid| *pid > 0);
            return Some(buffer);
        }
    }

    fn executable_path(pid: i32) -> Option<String> {
        let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let written = unsafe {
            libc::proc_pidpath(
                pid,
                buffer.as_mut_ptr().cast::<libc::c_void>(),
                buffer.len() as u32,
            )
        };
        if written <= 0 {
            return None;
        }
        let bytes = &buffer[..written as usize];
        Some(String::from_utf8_lossy(bytes).to_string())
    }

    pub(super) fn footprint_bytes(pid: i32) -> Option<u64> {
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        let flavor = libc::RUSAGE_INFO_V2;
        let written = unsafe {
            libc::proc_pid_rusage(pid, flavor, (&mut info as *mut libc::rusage_info_v2).cast())
        };
        (written == 0).then_some(info.ri_phys_footprint)
    }

    /// Seconds since the process started, from `proc_bsdinfo.pbi_start_tvsec`
    /// — a wall-clock stamp, so no mach timebase conversion (and no dependency
    /// on the deprecated mach bindings) is involved.
    pub(super) fn start_seconds_ago(pid: i32) -> Option<u64> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast::<libc::c_void>(),
                size,
            )
        };
        if written != size || info.pbi_start_tvsec == 0 {
            return None;
        }
        let started = info.pbi_start_tvsec;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_secs();
        now.checked_sub(started)
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn note_recycle() {}

#[cfg(not(target_os = "macos"))]
mod platform {
    /// WebView2 and WebKitGTK keep their renderer in-process or in a child the
    /// shell can name directly; neither is wired to this sampler yet, and an
    /// empty reading is honest where a fabricated one is not.
    pub(super) fn web_process_sample() -> super::WebProcessSample {
        super::WebProcessSample::default()
    }

    /// No helper ages without a wired-up sampler, and the guardian reads
    /// `None` as "cannot attribute this app's renderer" — the same answer a
    /// machine with no qualifying helper gives.
    pub(super) fn start_seconds_ago(_pid: i32) -> Option<u64> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(pid: i32, kind: &'static str, bytes: u64, age: Option<u64>) -> WebProcessReading {
        WebProcessReading {
            pid,
            kind,
            footprint_bytes: bytes,
            age_seconds: age,
        }
    }

    fn sample(readings: Vec<WebProcessReading>) -> WebProcessSample {
        WebProcessSample {
            readings,
            enumeration_failed: false,
            dropped: 0,
        }
    }

    #[test]
    fn sample_line_carries_the_app_and_every_helper() {
        let line = webview_memory_sample_line(
            0,
            Some((49720, 52_428_800)),
            &sample(vec![
                reading(49723, "webcontent", 114_890_752, Some(120)),
                reading(49722, "gpu", 39_936_000, None),
            ]),
        );
        assert_eq!(
            line,
            "1970-01-01T00:00:00Z app:49720=52428800 webkit=webcontent:49723=114890752@120s gpu:49722=39936000\n"
        );
    }

    #[test]
    fn sample_line_stays_readable_when_nothing_can_be_measured() {
        // The platform said no (or no helper is running): the line still
        // stamps the sample, so a flat curve is distinguishable from a
        // sampler that stopped writing.
        assert_eq!(
            webview_memory_sample_line(0, None, &sample(Vec::new())),
            "1970-01-01T00:00:00Z app:unknown webkit=none\n"
        );
    }

    #[test]
    fn sample_line_reports_enumeration_failure_as_error_not_none() {
        // `webkit=none` over a live 4 GB helper is the state that blinded the
        // 2026-09-23 balloon hour; a failed table read must say so.
        let failed = WebProcessSample {
            readings: Vec::new(),
            enumeration_failed: true,
            dropped: 0,
        };
        assert_eq!(
            webview_memory_sample_line(0, Some((49720, 100)), &failed),
            "1970-01-01T00:00:00Z app:49720=100 webkit=error\n"
        );
    }

    #[test]
    fn sample_line_counts_dropped_helpers() {
        let mut partial = sample(vec![reading(49723, "webcontent", 114_890_752, Some(120))]);
        partial.dropped = 2;
        assert_eq!(
            webview_memory_sample_line(0, Some((49720, 100)), &partial),
            "1970-01-01T00:00:00Z app:49720=100 webkit=webcontent:49723=114890752@120s dropped=2\n"
        );
    }

    #[test]
    fn footprint_attribution_takes_the_largest_young_webcontent() {
        // Helpers spawned at or after the shell's boot are attribution
        // candidates; the largest footprint among them is the drain signal.
        let readings = vec![
            reading(1, "webcontent", 3 * 1024 * 1024 * 1024, Some(600)),
            reading(2, "webcontent", 200 * 1024 * 1024, Some(1200)),
            reading(3, "gpu", 9 * 1024 * 1024 * 1024, Some(10)),
            reading(4, "webcontent", 2 * 1024 * 1024 * 1024, Some(60)),
        ];
        assert_eq!(
            app_webcontent_footprint_for_age(3600, &readings),
            Some(3 * 1024 * 1024 * 1024)
        );
    }

    #[test]
    fn footprint_attribution_admits_the_boot_slack_boundary() {
        // The 5s slack exists for sampling jitter around the boot instant: a
        // helper up to exactly shell-age + 5 qualifies, one second past is
        // another app's.
        let readings = vec![
            reading(2, "webcontent", 100 * 1024 * 1024, Some(3605)),
            reading(3, "webcontent", 200 * 1024 * 1024, Some(3606)),
        ];
        assert_eq!(
            app_webcontent_footprint_for_age(3600, &readings),
            Some(100 * 1024 * 1024)
        );
    }

    #[test]
    fn footprint_attribution_excludes_helpers_older_than_the_shell() {
        // A WebContent spawned before this shell booted belongs to another
        // app. No candidate means None, never a fabricated zero.
        let readings = vec![
            reading(1, "webcontent", 3 * 1024 * 1024 * 1024, Some(7200)),
            reading(3, "webcontent", 200 * 1024 * 1024, Some(3606)),
        ];
        assert_eq!(app_webcontent_footprint_for_age(3600, &readings), None);
    }

    #[test]
    fn footprint_attribution_ignores_helpers_without_an_age() {
        let readings = vec![reading(1, "webcontent", 3 * 1024 * 1024 * 1024, None)];
        assert_eq!(app_webcontent_footprint_for_age(3600, &readings), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn own_footprint_is_measurable_and_helpers_are_classified() {
        // The shell's own footprint is always readable (same-user process),
        // and the helper classifier only matches WebKit's XPC bundles.
        assert!(own_footprint_bytes().is_some_and(|bytes| bytes > 0));
        assert_eq!(
            platform::helper_kind("/x/com.apple.WebKit.WebContent.xpc/Contents/MacOS/WebContent"),
            Some("webcontent")
        );
        assert_eq!(
            platform::helper_kind("/System/Library/Frameworks/Safari.framework/Safari"),
            None
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn readings_never_include_this_process() {
        // The app is reported on its own field; letting it back in as a
        // helper would double-count the biggest number on the line.
        let own = std::process::id() as i32;
        assert!(web_process_sample()
            .readings
            .iter()
            .all(|reading| reading.pid != own));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn no_sampler_means_no_renderer_attribution() {
        // WebKitGTK and WebView2 have no wired-up sampler, so the guardian
        // must read "cannot attribute" rather than a fabricated footprint —
        // the empty sample and the missing boot age are the same answer.
        assert!(web_process_sample().readings.is_empty());
        assert_eq!(app_webcontent_footprint_bytes(), None);
    }
}
