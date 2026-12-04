//! Webview WebContent-process recycle — the renderer memory drain valve.
//!
//! Sustained streaming repaints feed macOS WebKit's per-process IOSurface
//! recycle pool, which caps at 512 retained surfaces (gigabytes of footprint
//! for chat-sized tiles) and never drains without system memory pressure.
//! A page reload does NOT drain it — same-origin navigation reuses the
//! WebProcess. The only reliable drain is replacing the process: this command
//! terminates the WebContent process via the `_killWebContentProcessAndResetState`
//! SPI (stable across macOS releases, absent from public headers — hence the
//! raw `msg_send`), then reloads the page once WebKit has relaunched a fresh
//! process. The frontend restores its state through the normal boot path
//! (localStorage selection + gateway history), the same flow as any reload.
//!
//! The frontend (`src/state/webview-recycle.js`) owns the policy: it fires
//! this only after long streaming episodes or when the renderer's footprint
//! crosses a threshold, and only at moments the reload is invisible (window
//! hidden) or cheap (a thread switch), never mid-run. The footprint reading
//! the policy arms on is served by [`webcontent_footprint_bytes`] below.

use tauri::Manager;

/// This app's WebContent footprint in bytes, for the renderer-side guardian.
/// `None` where the platform cannot measure, nothing qualifies, or the
/// boot-age attribution is ambiguous — the wall-clock policy stays in force
/// either way. Best-effort by contract: telemetry never breaks the path that
/// produced the reading.
#[tauri::command]
pub(crate) fn webcontent_footprint_bytes() -> Option<u64> {
    crate::webview_memory::app_webcontent_footprint_bytes()
}

#[tauri::command]
pub(crate) async fn recycle_web_content_process(app: tauri::AppHandle) -> Result<(), String> {
    let Some(webview_window) = app.get_webview_window("main") else {
        return Err("main window not found".to_string());
    };
    // Mark the drain in the memory curve before the process goes: the marker
    // plus the fresh pid in the following sample is how the operator tells
    // this app's WebContent apart from any other on the machine.
    crate::webview_memory::note_recycle();
    webview_window
        .with_webview(move |webview| recycle_platform(&webview))
        .map_err(|error| format!("webview recycle dispatch failed: {error}"))?;
    // Give WebKit a beat to tear the old process down before the reload
    // re-enters the page, so the fresh load lands in the fresh process.
    let handle = app.clone();
    let window = webview_window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(600));
        let _ = handle.run_on_main_thread(move || {
            let _ = window.with_webview(move |webview| reload_platform(&webview));
        });
    });
    Ok(())
}

#[cfg(target_os = "macos")]
fn recycle_platform(webview: &tauri::webview::PlatformWebview) {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2_web_kit::WKWebView;

    let Some(webview) = (unsafe { Retained::retain(webview.inner() as *mut WKWebView) }) else {
        return;
    };
    unsafe {
        let _: () = msg_send![&webview, _killWebContentProcessAndResetState];
    }
}

#[cfg(target_os = "macos")]
fn reload_platform(webview: &tauri::webview::PlatformWebview) {
    use objc2::rc::Retained;
    use objc2_web_kit::WKWebView;

    let Some(webview) = (unsafe { Retained::retain(webview.inner() as *mut WKWebView) }) else {
        return;
    };
    unsafe { webview.reload() };
}

#[cfg(not(target_os = "macos"))]
fn recycle_platform(_webview: &tauri::webview::PlatformWebview) {}

#[cfg(not(target_os = "macos"))]
fn reload_platform(_webview: &tauri::webview::PlatformWebview) {}
