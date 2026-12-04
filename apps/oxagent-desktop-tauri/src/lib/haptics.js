// The chrome-level haptic tick (macOS trackpad, AppKit's alignment pattern —
// HIG feedback for toggles and segmented controls). Fire-and-forget by
// contract: machines without a haptic trackpad no-op inside AppKit, web mode
// has no shell to ask (the invoke rejects), and a failed tick may never break
// the click it confirms.
import { invoke } from "@tauri-apps/api/core";

export function hapticTick() {
  invoke("haptic_tick").catch(() => {});
}
