//! Viewport capture — the Canvas browser pane's Screenshot→agent flow.
//!
//! macOS: `WKWebView.takeSnapshot` captures the app webview's visible
//! content. It needs no Screen Recording permission (it is our own webview,
//! and the snapshot API is exempt from the TCC prompt, unlike
//! `CGWindowListCreateImage`). The command's contract is deliberately just
//! "the whole viewport, base64 PNG": the frontend crops to the canvas pane's
//! bounding rect client-side (it owns the geometry and the device pixel
//! ratio) and spools the crop into the composer through the regular
//! attachment path — the same handoff a pasted screenshot takes.
//!
//! Windows (WebView2 `CapturePreview`) and Linux (WebKitGTK
//! `webkit_web_view_get_snapshot`) equivalents are not implemented yet; the
//! command reports a clear error and the frontend hides the button there.
//! The result travels as base64 over Tauri IPC like the clipboard-attachment
//! spool — never through a query string or element attribute.

use tauri::Manager;

#[tauri::command]
pub(crate) async fn capture_app_viewport(app: tauri::AppHandle) -> Result<String, String> {
    let Some(webview_window) = app.get_webview_window("main") else {
        return Err("main window not found".to_string());
    };
    let (tx, rx) = tokio::sync::oneshot::channel::<Result<String, String>>();
    webview_window
        .with_webview(move |webview| {
            // macOS: registers the async snapshot handler and returns
            // immediately (the completion arrives on the main thread AFTER
            // this closure unwinds — blocking here would deadlock). Other
            // platforms complete synchronously through the same sender.
            capture_platform_viewport(&webview, tx);
        })
        .map_err(|error| format!("viewport capture dispatch failed: {error}"))?;
    match rx.await {
        Ok(result) => result,
        Err(_) => Err("viewport capture channel closed".to_string()),
    }
}

#[cfg(target_os = "macos")]
use objc2_app_kit::NSImage;

#[cfg(target_os = "macos")]
fn capture_platform_viewport(
    webview: &tauri::webview::PlatformWebview,
    tx: tokio::sync::oneshot::Sender<Result<String, String>>,
) {
    use base64::Engine as _;
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_foundation::NSError;
    use objc2_web_kit::WKWebView;

    let Some(webview) = (unsafe { Retained::retain(webview.inner() as *mut WKWebView) }) else {
        let _ = tx.send(Err("WKWebView handle is gone".to_string()));
        return;
    };
    // The completion block is a Fn — the one-shot sender rides in a
    // RefCell so the single invocation can take it.
    let tx = std::cell::RefCell::new(Some(tx));
    let handler = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        let result = (|| -> Result<String, String> {
            if !error.is_null() {
                let message = unsafe { &*error }.localizedDescription().to_string();
                return Err(format!("viewport snapshot failed: {message}"));
            }
            let image = unsafe { Retained::retain(image) }
                .ok_or_else(|| "viewport snapshot produced no image".to_string())?;
            let png = encode_png(&image)?;
            Ok(base64::engine::general_purpose::STANDARD.encode(png))
        })();
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(result);
        }
    });
    // `None` configuration = the visible viewport at full fidelity.
    unsafe {
        webview.takeSnapshotWithConfiguration_completionHandler(None, &handler);
    }
}

/// NSImage → PNG bytes: pull the CGImage, wrap it in an NSBitmapImageRep,
/// let AppKit encode. Premultiplied-alpha details stay inside AppKit this
/// way — the screenshot of a normal page is fully opaque anyway.
#[cfg(target_os = "macos")]
fn encode_png(image: &NSImage) -> Result<Vec<u8>, String> {
    use objc2::AnyThread;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;

    let cg =
        unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }
            .ok_or_else(|| "viewport snapshot has no CGImage".to_string())?;
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &cg);
    let data = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or_else(|| "viewport snapshot PNG encoding failed".to_string())?;
    let length = data.length();
    let mut bytes = vec![0u8; length];
    unsafe {
        data.getBytes_length(
            std::ptr::NonNull::new(bytes.as_mut_ptr().cast()).expect("vec pointer is non-null"),
            length,
        );
    }
    Ok(bytes)
}

#[cfg(not(target_os = "macos"))]
fn capture_platform_viewport(
    _webview: &tauri::webview::PlatformWebview,
    tx: tokio::sync::oneshot::Sender<Result<String, String>>,
) {
    let _ = tx.send(Err(
        "viewport capture is macOS-only right now (WebView2/WebKitGTK pending)".to_string(),
    ));
}
