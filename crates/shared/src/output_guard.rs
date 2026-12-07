//! Bounds for retained model text (UTF-8 bytes, separately for each field).

pub const DEFAULT_TURN_TEXT_CHAR_CAP: usize = 1_000_000;
pub const MAX_TURN_TEXT_CHAR_CAP: usize = 8_000_000;

/// Zero opts out of the soft cap, not the host's hard memory ceiling.
pub fn effective_text_cap(configured: usize) -> usize {
    if configured == 0 {
        MAX_TURN_TEXT_CHAR_CAP
    } else {
        configured.min(MAX_TURN_TEXT_CHAR_CAP)
    }
}
