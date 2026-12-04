// macOS trackpad haptics for chrome-level confirmations (HIG: the alignment
// pattern is the light tick segmented controls and toggles use). Sync Tauri
// commands run on the main thread, which the haptic performer requires;
// machines without a haptic trackpad no-op inside AppKit. Other platforms:
// a deliberate no-op — the frontend fires the tick and never checks.

#[tauri::command]
pub(crate) fn haptic_tick() {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSHapticFeedbackPerformer;
        use objc2_app_kit::{
            NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime,
        };
        let performer = NSHapticFeedbackManager::defaultPerformer();
        performer.performFeedbackPattern_performanceTime(
            NSHapticFeedbackPattern::Alignment,
            NSHapticFeedbackPerformanceTime::Default,
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        // No haptic surface — the tick is fire-and-forget by contract.
    }
}
