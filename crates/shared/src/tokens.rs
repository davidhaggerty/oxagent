//! Token estimation utilities shared across the runtime.
//!
//! OxAgent does not ship a real tokenizer (that would pin the estimate to one
//! model family and add a heavy dependency). Instead every context-pressure
//! surface — the live OxLoop meter, the auto-compaction trigger, the
//! `/api/v1/sessions/:id/context` breakdown, and the lifecycle hook — reduces
//! through the two functions in this module so the estimate is **consistent**
//! across surfaces, even if it is not exact.
//!
//! Text uses the long-standing `chars / 4` heuristic (within ~20% for typical
//! code and prose). Images use the OpenAI tile-counting formula so a multimodal
//! turn is priced by its image tiles rather than its raw base64 payload — a
//! turn that carries an image stays visible to the compaction trigger.
//!
//! Keeping the image math here (rather than in `llm-providers`) lets every crate
//! reason about tokens without depending on the provider layer. The
//! `MessageContent`-aware dispatcher lives in `llm-providers::tokens` next to the
//! type it inspects; this module holds the pure primitives it builds on.

/// Estimate the token cost of a chunk of text.
///
/// The `chars / 4` heuristic is deliberately rough but stable: it is the same
/// estimate the runtime has always used for text, so switching text to a real
/// tokenizer later would only require changing this one function (and would
/// shift every surface uniformly rather than introducing cross-surface drift).
#[inline]
pub fn estimate_text_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

/// Per-block structural overhead for JSON framing and type tags. Added
/// block priced by the `MessageContent`-aware estimator.
pub const BLOCK_OVERHEAD_TOKENS: usize = 4;

/// Role-field framing overhead added to every priced message.
pub const ROLE_OVERHEAD_TOKENS: usize = 4;

/// Conservative token count used when an image's dimensions cannot be read
/// (corrupt header, unrecognised format, empty payload). Falls back to the cost
/// of a single high-detail tile so the estimate errs on the side of "the image
/// is here and costs something" rather than silently zeroing it out.
pub const FALLBACK_IMAGE_TOKENS: usize = 765;

/// Fixed token cost OpenAI assigns to a `detail: "low"` image regardless of
/// dimensions.
pub const LOW_DETAIL_IMAGE_TOKENS: usize = 85;

/// Bytes of audio per estimated token on the `input_audio` path.
///
/// Audio tokenization is model-specific and not published, so this is a
/// deliberately coarse payload-to-token ratio rather than a per-format
/// formula — the same class of approximation as [`FALLBACK_IMAGE_TOKENS`],
/// for the same reason: the context gauge and the compaction threshold must
/// see a non-zero cost rather than an invented precision.
///
/// It errs HIGH for uncompressed WAV (16-bit stereo is ~176 kB/s, so ~176
/// tokens/s here against a real ~10–25 tokens/s) and LOW for compressed MP3
/// (~40 kB/s at 320 kbps). Over-counting pushes the pressure meter toward
/// compacting early; under-counting risks overrunning the window. Early
/// compaction is recoverable, an overrun is not.
pub const AUDIO_BYTES_PER_TOKEN: usize = 1000;

/// Estimate the token cost of an inline audio part from its base64 payload
/// length. See [`AUDIO_BYTES_PER_TOKEN`] for the basis and which direction it
/// errs in.
pub fn estimate_audio_tokens(base64_len: usize) -> usize {
    // 3 base64 characters per byte, then bytes → tokens.
    let byte_len = base64_len / 3;
    byte_len / AUDIO_BYTES_PER_TOKEN + 1
}

/// OpenAI's high-detail image token formula: `base + tiles * per_tile` where
/// the base is [`LOW_DETAIL_IMAGE_TOKENS`] and each 512×512 tile adds 170.
const HIGH_DETAIL_BASE: usize = LOW_DETAIL_IMAGE_TOKENS;
const HIGH_DETAIL_PER_TILE: usize = 170;
/// High-detail images are first fit into a 2048×2048 bounding square; any side
/// longer than 2048 is scaled down to 2048 before tiling.
const MAX_BASE_DIMENSION: u32 = 2048;
/// Tiles are computed on a 512×512 grid after the base-fit scaling above.
const TILE_SIZE: u32 = 512;

/// Estimate the token cost of an image given its pixel dimensions and the
/// requested `detail` level.
///
/// Implements OpenAI's documented tile-counting formula:
///
/// 1. `low` → fixed 85 tokens, dimensions ignored.
/// 2. `high` / `auto` (treated as high, the safe upper bound) → scale the image
///    to fit within a 2048×2048 square (the longest side capped at 2048), then
///    count the number of 512×512 tiles the scaled image covers, and return
///    `85 + tiles * 170`.
///
/// `auto` is mapped to the high-detail cost so the estimate reflects the worst
/// case the provider may bill; the live request still sends `detail: "auto"`
/// unchanged.
///
/// Unknown detail values (anything other than `"low"`) are treated as
/// high-detail for the same reason — better to overestimate than to drop the
/// image from the pressure calculation entirely.
pub fn estimate_image_tokens(width: u32, height: u32, detail: Option<&str>) -> usize {
    // `low` is a fixed cost; everything else (including `auto` and any
    // unrecognised value) falls through to the high-detail tile math so we
    // never silently zero out an image.
    if detail
        .map(|d| d.eq_ignore_ascii_case("low"))
        .unwrap_or(false)
    {
        return LOW_DETAIL_IMAGE_TOKENS;
    }
    // Degenerate dimensions (zero, or so large they overflow) cannot be tiled
    // meaningfully; fall back to a single high-detail tile's worth.
    if width == 0 || height == 0 {
        return FALLBACK_IMAGE_TOKENS;
    }
    let scaled = scale_to_base_dimension(width, height);
    let tiles = tile_count(scaled.0, scaled.1);
    HIGH_DETAIL_BASE + tiles * HIGH_DETAIL_PER_TILE
}

/// Scale an image so its longest side is at most [`MAX_BASE_DIMENSION`],
/// preserving aspect ratio. Returns the scaled `(width, height)`. Inputs are
/// already checked for zero by the caller.
fn scale_to_base_dimension(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= MAX_BASE_DIMENSION {
        return (width, height);
    }
    let scale = MAX_BASE_DIMENSION as f64 / longest as f64;
    // Round up so we never under-count tiles on the boundary; ceil keeps the
    // estimate conservative. `max(1)` guards against a width/height rounding
    // to zero after scaling a very thin image.
    let scaled_width = ((width as f64) * scale).ceil() as u64;
    let scaled_height = ((height as f64) * scale).ceil() as u64;
    (scaled_width.max(1) as u32, scaled_height.max(1) as u32)
}

/// Number of 512×512 tiles the given (post-base-fit) dimensions cover.
fn tile_count(width: u32, height: u32) -> usize {
    let tiles_wide = width.div_ceil(TILE_SIZE) as usize;
    let tiles_high = height.div_ceil(TILE_SIZE) as usize;
    tiles_wide.max(1) * tiles_high.max(1)
}

/// Read the pixel dimensions of a base64-encoded image payload.
///
/// Accepts a raw base64 string (with or without a leading `data:...;base64, `
/// prefix) and decodes only the image header — the full pixel buffer is never
/// materialised. Returns `None` for malformed base64 or an unreadable header,
/// in which case callers should fall back to [`FALLBACK_IMAGE_TOKENS`].
pub fn image_dimensions_from_base64(base64: &str) -> Option<(u32, u32)> {
    let payload = strip_data_uri_prefix(base64);
    let bytes = decode_base64(payload)?;
    imagesize::blob_size(&bytes)
        .ok()
        .map(|size| (size.width as u32, size.height as u32))
}

/// Strip an optional `data:<mime>;base64,` prefix, returning the raw base64
/// payload. Tolerates a missing prefix (the URL may already be a bare base64
/// string) and trims surrounding whitespace.
fn strip_data_uri_prefix(value: &str) -> &str {
    let trimmed = value.trim();
    match trimmed.find(",") {
        Some(idx) if trimmed.starts_with("data:") => &trimmed[idx + 1..],
        _ => trimmed,
    }
}

/// Decode a base64 string into bytes using the standard alphabet. Returns
/// `None` on any decode error rather than propagating — token estimation must
/// never break a run.
fn decode_base64(base64: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    // Ignore whitespace/newlines some clients embed in data URIs.
    let cleaned: String = base64.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(&cleaned)
        .or_else(|_| {
            // Some payloads use the URL-safe alphabet; accept it as a fallback.
            base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&cleaned)
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_estimate_scales_with_payload_and_never_zeroes() {
        // 3 KiB of audio base64-encodes to ~4 KiB, so ~3 tokens + the floor
        // that keeps an empty clip non-zero.
        let small = estimate_audio_tokens(4_096);
        let large = estimate_audio_tokens(4_096 * 100);
        assert!(small > 0, "an audio part must never estimate as free");
        assert!(large > small, "a bigger clip must cost more");
        // Monotonic, not linear-in-the-wrong-way: 100x the payload is far more
        // than 100x the tokens.
        assert!(large > small * 50, "got {large} vs {small}");
        // An empty payload still counts one token rather than vanishing from
        // the pressure meter.
        assert_eq!(estimate_audio_tokens(0), 1);
    }

    #[test]
    fn text_estimate_rounds_up() {
        assert_eq!(estimate_text_tokens(""), 0);
        assert_eq!(estimate_text_tokens("hi"), 1); // 2 chars -> ceil(2/4) = 1
        assert_eq!(estimate_text_tokens("abcdefg"), 2); // 7 chars -> ceil(7/4) = 2
        assert_eq!(estimate_text_tokens("abcdefgh"), 2); // 8 chars -> 2
    }

    #[test]
    fn text_estimate_counts_chars_not_bytes() {
        // 4 CJK chars = 12 UTF-8 bytes but only 4 chars -> 1 token, not 3.
        assert_eq!(estimate_text_tokens("你好世界"), 1);
    }

    #[test]
    fn low_detail_is_fixed_cost() {
        assert_eq!(
            estimate_image_tokens(1, 1, Some("low")),
            LOW_DETAIL_IMAGE_TOKENS
        );
        assert_eq!(
            estimate_image_tokens(10_000, 10_000, Some("low")),
            LOW_DETAIL_IMAGE_TOKENS
        );
        assert_eq!(
            estimate_image_tokens(512, 512, Some("LOW")),
            LOW_DETAIL_IMAGE_TOKENS
        );
    }

    #[test]
    fn high_detail_single_tile_under_512() {
        // A 256x256 image fits in one tile: 85 + 1*170 = 255.
        assert_eq!(estimate_image_tokens(256, 256, Some("high")), 255);
        assert_eq!(estimate_image_tokens(256, 256, None), 255); // None treated as high
    }

    #[test]
    fn high_detail_exact_512_is_one_tile() {
        // Exactly 512x512 is one tile.
        assert_eq!(estimate_image_tokens(512, 512, Some("high")), 255);
    }

    #[test]
    fn high_detail_2x2_tiles() {
        // 1024x1024 after base-fit (no scaling, <= 2048) is 2x2 = 4 tiles.
        // 85 + 4*170 = 765.
        assert_eq!(estimate_image_tokens(1024, 1024, Some("high")), 765);
    }

    #[test]
    fn auto_treated_as_high_detail() {
        // auto should match high (the conservative upper bound).
        assert_eq!(
            estimate_image_tokens(1024, 1024, Some("auto")),
            estimate_image_tokens(1024, 1024, Some("high"))
        );
    }

    #[test]
    fn large_image_is_scaled_to_2048() {
        // 4096x4096 scales down to 2048x2048 = 4x4 = 16 tiles.
        // 85 + 16*170 = 2805.
        assert_eq!(estimate_image_tokens(4096, 4096, Some("high")), 2805);
    }

    #[test]
    fn very_large_dimensions_do_not_overflow() {
        // Should not panic on huge inputs; result is bounded by the 2048 cap.
        let tokens = estimate_image_tokens(u32::MAX, u32::MAX, Some("high"));
        assert!(tokens >= HIGH_DETAIL_BASE);
        // 2048/512 = 4, so 4x4 = 16 tiles max after scaling.
        assert_eq!(tokens, 85 + 16 * 170);
    }

    #[test]
    fn zero_dimensions_fall_back() {
        assert_eq!(
            estimate_image_tokens(0, 0, Some("high")),
            FALLBACK_IMAGE_TOKENS
        );
        assert_eq!(
            estimate_image_tokens(100, 0, Some("high")),
            FALLBACK_IMAGE_TOKENS
        );
        assert_eq!(
            estimate_image_tokens(0, 100, Some("high")),
            FALLBACK_IMAGE_TOKENS
        );
    }

    #[test]
    fn non_square_aspect_ratio_tiles_correctly() {
        // 1024x512 -> 2 wide x 1 high = 2 tiles. 85 + 2*170 = 425.
        assert_eq!(estimate_image_tokens(1024, 512, Some("high")), 425);
    }

    #[test]
    fn thin_image_does_not_round_to_zero() {
        // A 1x3000 image: longest side 3000 > 2048, scales to width ~1, height 2048.
        // Tiles: ceil(1/512)=1 wide x ceil(2048/512)=4 high = 4 tiles. 85+680=765.
        let tokens = estimate_image_tokens(1, 3000, Some("high"));
        assert_eq!(tokens, 765);
    }

    #[test]
    fn strip_data_uri_prefix_handles_formats() {
        assert_eq!(
            strip_data_uri_prefix("data:image/png;base64, ABCD"),
            " ABCD"
        );
        assert_eq!(strip_data_uri_prefix("data:image/jpeg;base64,ABCD"), "ABCD");
        assert_eq!(strip_data_uri_prefix("ABCD"), "ABCD");
        assert_eq!(strip_data_uri_prefix("  ABCD  "), "ABCD");
    }

    #[test]
    fn image_dimensions_from_base64_reads_png_header() {
        // A 2x3 transparent PNG (minimal valid header).
        let png = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
            0x00, 0x00, 0x00, 0x0D, // IHDR length
            0x49, 0x48, 0x44, 0x52, // "IHDR"
            0x00, 0x00, 0x00, 0x02, // width = 2
            0x00, 0x00, 0x00, 0x03, // height = 3
            0x08, 0x06, 0x00, 0x00, 0x00, // bit depth, color type, etc.
            0x5d, 0xe5, 0xc6, 0x07, // CRC
        ];
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let dims = image_dimensions_from_base64(&b64);
        assert_eq!(dims, Some((2, 3)));
    }

    #[test]
    fn image_dimensions_from_base64_with_data_uri_prefix() {
        let png = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x5d, 0xe5, 0xc6, 0x07,
        ];
        use base64::Engine;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let data_uri = format!("data:image/png;base64,{}", b64);
        assert_eq!(image_dimensions_from_base64(&data_uri), Some((2, 3)));
    }

    #[test]
    fn image_dimensions_from_base64_returns_none_for_garbage() {
        assert_eq!(image_dimensions_from_base64("not-valid-base64!!!"), None);
        assert_eq!(image_dimensions_from_base64(""), None);
    }
}
