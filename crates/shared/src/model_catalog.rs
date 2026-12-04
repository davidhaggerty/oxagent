//! Built-in context-window catalog for well-known model names.
//!
//! The runtime's context budget derives from the model's real context window,
//! not a flat global default. Providers rarely report the window on their
//! `/v1/models` endpoint (DeepSeek's, for one, returns bare ids), so this table
//! seeds the known values: the DeepSeek harness pins
//! `DEFAULT_CONTEXT_WINDOW = 1_000_000` for the v4 generation (flash/pro and
//! the generic `deepseek-chat`/`deepseek-reasoner` aliases on the same backend).
//!
//! Resolution order (enforced in `AgentPool::runtime_config`):
//!
//! 1. per-profile `context_window_tokens` (operator explicit),
//! 2. this catalog, matched on the profile's model name,
//! 3. the global `[agent.loop] context_window_tokens` (default 32k) — the
//!    documented fallback for models the catalog doesn't know.
//!
//! The table is a fallback, not a registry: extend it freely, and an explicit
//! per-profile value always wins.

/// Exact retired ids whose provider documents a replacement. Keep these out
/// of prefix matching: neither a family nor an unrelated free plan is retired.
const RETIRED_MODEL_REPLACEMENTS: &[(&str, &str)] = &[
    (
        "minimax/minimax-m3.1-flash:free",
        "minimax/minimax-m3.1-flash",
    ),
    (
        "minimax/minimax-m3.1-flash-20261019:free",
        "minimax/minimax-m3.1-flash",
    ),
];

fn retired_model_replacement(model: &str) -> Option<&'static str> {
    RETIRED_MODEL_REPLACEMENTS
        .iter()
        .find(|(id, _)| model.trim().eq_ignore_ascii_case(id))
        .map(|(_, replacement)| *replacement)
}

/// Longest-prefix lookup shared by every catalog in this module: case-insensitive,
/// vendor-prefix tails after `/` resolve through their base entry, empty input
/// never matches.
fn catalog_lookup<'a, T>(model: &str, table: &'a [(&str, T)]) -> Option<&'a T> {
    let needle = model.trim().to_ascii_lowercase();
    if needle.is_empty() || retired_model_replacement(&needle).is_some() {
        return None;
    }
    let mut candidates = vec![needle.as_str()];
    if let Some((_, tail)) = needle.rsplit_once('/') {
        candidates.push(tail);
    }
    candidates.into_iter().find_map(|candidate| {
        table
            .iter()
            .filter(|(prefix, _)| candidate.starts_with(prefix))
            .max_by_key(|(prefix, _)| prefix.len())
            .map(|(_, value)| value)
    })
}

/// Catalog entries: `(name prefix, context window in tokens)`.
///
/// Matching is case-insensitive prefix matching, so dated/suffixed variants
/// (`deepseek-v4-flash-0828`, `GLM-4.6-Flash`) resolve through their base
/// entry. The longest matching prefix wins.
const CATALOG: &[(&str, usize)] = &[
    // DeepSeek — the v4 generation serves a 1M-token context (384K max
    // output) on the official API, and the generic `deepseek-chat` /
    // `deepseek-reasoner` aliases resolve to that same v4 backend. The bare
    // `deepseek-flash` alias the OpenCode Go gateway serves rides the same
    // backend (the `deepseek-v4` entries above do not prefix-match it).
    // `deepseek-coder` is a retired V2-era alias, kept at its historical 128K.
    ("deepseek-v4-flash", 1_000_000),
    ("deepseek-v4-pro", 1_000_000),
    // The v4.1 refresh stays on the same backend and window; aggregator ids
    // surface it as `deepseek-v4.1-flash` / `deepseek-v4.1-pro`, which the
    // `deepseek-v4` entries above do not prefix-match (`.` vs `-`).
    ("deepseek-v4.1", 1_000_000),
    ("deepseek-flash", 1_000_000),
    ("deepseek-chat", 1_000_000),
    ("deepseek-reasoner", 1_000_000),
    ("deepseek-coder", 128_000),
    // GLM (Z.ai) — 4.5 raised to 128k, 4.6 to 200k. The 5.2/5.3 generation
    // ships a 1M window (OpenRouter serves the default slug at 1,048,576);
    // 5.0/5.1 and the turbo variants stay at 200k.
    ("glm-5.3", 1_048_576),
    ("glm-5.2", 1_048_576),
    ("glm-5", 200_000),
    ("glm-4.6", 200_000),
    ("glm-4.5", 128_000),
    ("glm-4", 128_000),
    // OpenAI — GPT-6 and 5.6 at 1.05M, GPT-5 at 400k, 4.1 at ~1M,
    // 4o at 128k, o-series at 200k.
    ("gpt-6", 1_050_000),
    ("gpt-5.6", 1_050_000),
    ("gpt-5", 400_000),
    ("gpt-4.1", 1_047_576),
    ("gpt-4o", 128_000),
    ("o3", 200_000),
    ("o4-mini", 200_000),
    // Anthropic — the Claude 4/4.5 generation serves a standard 200k window
    // (a 1M beta exists behind explicit beta headers the harness never sends,
    // so the standard window is the honest budget).
    ("claude", 200_000),
    // Google — 2.5 generation standardized on ~1M.
    ("gemini-2.5-pro", 1_048_576),
    ("gemini-2.5-flash", 1_048_576),
    ("gemini-2.0", 1_048_576),
    // OpenCode Go (`opencode.ai/zen/go`) serves a rotating aggregator catalog
    // whose `/v1/models` carries bare ids — windows below come from the
    // endpoint's models.dev listing cross-checked against the vendor rows.
    // MiMo (Xiaomi): the v2 generation serves 1,048,576 at the vendor; the
    // omni multimodal variant is the family's 256k outlier.
    ("mimo-v2-omni", 262_144),
    ("mimo-v2", 1_048_576),
    // Kimi (Moonshot): k3 raised the window to 1M; the k2.x generation
    // (k2.5/k2.6/k2.7-code) serves 262,144.
    ("kimi-k3", 1_048_576),
    ("kimi-k2", 262_144),
    // MiniMax: m3 at the vendor's 1,048,576; the m2.x generation 204,800.
    ("minimax-m3", 1_048_576),
    ("minimax-m2", 204_800),
    // Qwen (Alibaba): the 3.6+/3.7/3.8 API tiers serve 1M. qwen3.5-plus is
    // the exception — Alibaba's own API lists 1M but the Go tier serves it
    // at 262,144, and the catalog takes the serving endpoint's number: an
    // over-large budget overflows the real window, a small one only compacts
    // earlier. The 3.8 entry stays variant-scoped because the open-weights
    // qwen3.8-27b serves 262k.
    ("qwen3.8-flash", 1_000_000),
    ("qwen3.8-max", 1_000_000),
    ("qwen3.7", 1_000_000),
    ("qwen3.6-plus", 1_000_000),
    ("qwen3.5", 262_144),
    // Grok (xAI): the 4.5+ generation serves 500k. Deliberately not a
    // family-wide `grok-4` entry — 4.0/4.1 serve 256k/200k.
    ("grok-4.5", 500_000),
    ("grok-4.6", 500_000),
    ("grok-4.7", 500_000),
    // LongCat (Meituan): 2.0 serves 1M.
    ("longcat", 1_000_000),
    // Hunyuan (Tencent's `hy` ids): hy3 at 256k, the hy4 preview at 1,024,000.
    ("hy3", 256_000),
    ("hy4-preview", 1_024_000),
    // Muse Spark contributor tiers: 1,048,576.
    ("muse-spark", 1_048_576),
    // OpenCode's own omen-alpha: 500k per the endpoint listing.
    ("omen-alpha", 500_000),
];

/// Look up the context window for a model name.
///
/// Case-insensitive longest-prefix match; dated/suffixed variants resolve
/// through their base entry. Aggregator ids that carry a vendor prefix
/// (`deepseek/deepseek-v4-flash-0731`, `z-ai/glm-5.2` on OpenRouter, or the
/// `~`-marked warm variants) resolve through the segment after the last `/`
/// when the full id doesn't match. Returns `None` for unknown models, in
/// which case the caller falls back to the global config window.
pub fn context_window_tokens_for(model: &str) -> Option<usize> {
    catalog_lookup(model, CATALOG).copied()
}

/// Per-model price in USD per million tokens. `None` everywhere it matters:
/// an unknown model prices to `None` and every surface renders "unknown" —
/// never a silent zero or an estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    pub input_per_mtok: f64,
    pub cached_input_per_mtok: Option<f64>,
    pub output_per_mtok: f64,
}

impl Pricing {
    /// Estimate the USD cost of one call's token usage (per-million rates).
    ///
    /// One formula covers both reporting shapes: with a reported breakdown the
    /// unclassified remainder (prompt tokens beyond cached + miss, i.e. calls
    /// that reported nothing) charges at the input rate, cache reads at the
    /// cache rate; without a breakdown both split terms are 0, so the whole
    /// prompt charges at input — the conservative upper bound, never a
    /// fabricated saving. A missing cache rate falls back to the input rate.
    pub fn estimate_cost(
        &self,
        prompt_tokens: usize,
        completion_tokens: usize,
        cached_input_tokens: usize,
        cache_miss_tokens: usize,
    ) -> f64 {
        let unclassified_input =
            prompt_tokens.saturating_sub(cached_input_tokens.saturating_add(cache_miss_tokens));
        let cached_rate = self.cached_input_per_mtok.unwrap_or(self.input_per_mtok);
        let input_usd = (cache_miss_tokens + unclassified_input) as f64 * self.input_per_mtok
            + cached_input_tokens as f64 * cached_rate;
        let output_usd = completion_tokens as f64 * self.output_per_mtok;
        (input_usd + output_usd) / 1_000_000.0
    }

    /// Deterministic provenance tag frozen onto spend records at write time,
    /// so a historical cost stays attributable to the numbers that produced
    /// it after prices change. `p1:` scopes the format; `-` marks an
    /// unreported cached rate.
    pub fn revision(&self) -> String {
        fn num(value: f64) -> String {
            format!("{value:?}")
        }
        let cached = self
            .cached_input_per_mtok
            .map(num)
            .unwrap_or_else(|| "-".to_string());
        format!(
            "p1:{}:{}:{}",
            num(self.input_per_mtok),
            cached,
            num(self.output_per_mtok)
        )
    }
}

/// Catalog entries: `(name prefix, USD per million tokens)` — public list
/// prices. Deliberately sparse: a family only appears where the list price is
/// unambiguous (Anthropic prices opus/sonnet/haiku apart, so the entries stay
/// family-specific rather than one `claude` row). Aggregator/volatile tiers
/// stay out — the operator's `[cost] price_per_mtok` override is the source
/// for those, and `None` is always the honest answer over a guess.
const PRICING_CATALOG: &[(&str, Pricing)] = &[
    // Anthropic. Cached input is the 5-minute cache-read rate (0.1× input).
    (
        "claude-opus",
        Pricing {
            input_per_mtok: 15.0,
            cached_input_per_mtok: Some(1.50),
            output_per_mtok: 75.0,
        },
    ),
    (
        "claude-sonnet",
        Pricing {
            input_per_mtok: 3.0,
            cached_input_per_mtok: Some(0.30),
            output_per_mtok: 15.0,
        },
    ),
    (
        "claude-3-7-sonnet",
        Pricing {
            input_per_mtok: 3.0,
            cached_input_per_mtok: Some(0.30),
            output_per_mtok: 15.0,
        },
    ),
    (
        "claude-3-5-sonnet",
        Pricing {
            input_per_mtok: 3.0,
            cached_input_per_mtok: Some(0.30),
            output_per_mtok: 15.0,
        },
    ),
    (
        "claude-haiku",
        Pricing {
            input_per_mtok: 1.0,
            cached_input_per_mtok: Some(0.10),
            output_per_mtok: 5.0,
        },
    ),
    (
        "claude-3-5-haiku",
        Pricing {
            input_per_mtok: 0.80,
            cached_input_per_mtok: Some(0.08),
            output_per_mtok: 4.0,
        },
    ),
    // GPT-6 estimates use the Standard short-context list rates from
    // https://developers.openai.com/api/docs/pricing. The flat estimator does
    // not model the >272K input surcharge, cache writes, or alternate tiers.
    (
        "gpt-6.2-astra",
        Pricing {
            input_per_mtok: 8.0,
            cached_input_per_mtok: Some(0.40),
            output_per_mtok: 40.0,
        },
    ),
    (
        "gpt-6.2-sol",
        Pricing {
            input_per_mtok: 2.0,
            cached_input_per_mtok: Some(0.10),
            output_per_mtok: 10.0,
        },
    ),
    (
        "gpt-6.1-sol",
        Pricing {
            input_per_mtok: 2.0,
            cached_input_per_mtok: Some(0.10),
            output_per_mtok: 10.0,
        },
    ),
    (
        "gpt-6.1-terra",
        Pricing {
            input_per_mtok: 1.0,
            cached_input_per_mtok: Some(0.05),
            output_per_mtok: 5.0,
        },
    ),
    (
        "gpt-6-astra",
        Pricing {
            input_per_mtok: 10.0,
            cached_input_per_mtok: Some(1.0),
            output_per_mtok: 50.0,
        },
    ),
    (
        "gpt-6-sol",
        Pricing {
            input_per_mtok: 2.0,
            cached_input_per_mtok: Some(0.20),
            output_per_mtok: 10.0,
        },
    ),
    (
        "gpt-6-luna",
        Pricing {
            input_per_mtok: 0.10,
            cached_input_per_mtok: Some(0.01),
            output_per_mtok: 0.50,
        },
    ),
    // Other OpenAI Standard rates.
    (
        "gpt-5-mini",
        Pricing {
            input_per_mtok: 0.25,
            cached_input_per_mtok: Some(0.025),
            output_per_mtok: 2.0,
        },
    ),
    (
        "gpt-5",
        Pricing {
            input_per_mtok: 1.25,
            cached_input_per_mtok: Some(0.125),
            output_per_mtok: 10.0,
        },
    ),
    (
        "gpt-4.1",
        Pricing {
            input_per_mtok: 2.0,
            cached_input_per_mtok: Some(0.50),
            output_per_mtok: 8.0,
        },
    ),
    (
        "gpt-4o",
        Pricing {
            input_per_mtok: 2.5,
            cached_input_per_mtok: Some(1.25),
            output_per_mtok: 10.0,
        },
    ),
    (
        "o3",
        Pricing {
            input_per_mtok: 2.0,
            cached_input_per_mtok: Some(0.50),
            output_per_mtok: 8.0,
        },
    ),
    (
        "o4-mini",
        Pricing {
            input_per_mtok: 1.10,
            cached_input_per_mtok: Some(0.275),
            output_per_mtok: 4.40,
        },
    ),
    // Google. Gemini cached input is context-caching read pricing (0.25×
    // input on the 2.5 tiers).
    (
        "gemini-2.5-pro",
        Pricing {
            input_per_mtok: 1.25,
            cached_input_per_mtok: Some(0.31),
            output_per_mtok: 10.0,
        },
    ),
    (
        "gemini-2.5-flash",
        Pricing {
            input_per_mtok: 0.30,
            cached_input_per_mtok: Some(0.075),
            output_per_mtok: 2.50,
        },
    ),
    (
        "gemini-2.0",
        Pricing {
            input_per_mtok: 0.10,
            cached_input_per_mtok: Some(0.025),
            output_per_mtok: 0.40,
        },
    ),
];

/// Look up the built-in list price for a model name — same matching rules
/// as the window catalog. `None` = unknown price; callers fall back to the
/// operator's `[cost] price_per_mtok` override (resolution order:
/// override → this catalog → unknown).
pub fn pricing_for(model: &str) -> Option<Pricing> {
    catalog_lookup(model, PRICING_CATALOG).copied()
}

/// Catalog ids nearest to `model`, for the did-you-mean appended to a
/// provider model-404. Case-insensitive, resolved through the same
/// tail-after-`/` shape [`catalog_lookup`] uses; a prefix relationship (the
/// common stale-variant case: `glm-5.3-flash` requested after `glm-5.3` was
/// retired) scores as a match, anything else falls to edit distance. Nearest
/// first, capped at `max`. For an exact retired id, return only the
/// documented replacement.
pub fn similar_model_names(model: &str, max: usize) -> Vec<String> {
    if max == 0 {
        return Vec::new();
    }
    if let Some(replacement) = retired_model_replacement(model) {
        return vec![replacement.to_string()];
    }

    fn edit_distance(a: &str, b: &str) -> usize {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        let mut previous: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.iter().enumerate() {
            let mut current = vec![i + 1];
            for (j, cb) in b.iter().enumerate() {
                let cost = usize::from(ca != cb);
                current.push(
                    (previous[j] + cost)
                        .min(previous[j + 1] + 1)
                        .min(current[j] + 1),
                );
            }
            previous = current;
        }
        previous[b.len()]
    }

    let query = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .trim()
        .to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, usize, usize, &str)> = CATALOG
        .iter()
        .map(|(name, _)| {
            let known = name.to_ascii_lowercase();
            // Tier 0: the exact id. Tier 1: a stale variant — one name is a
            // prefix of the other, and the longest known name is the most
            // specific match (mirrors `catalog_lookup`'s longest-prefix
            // rule). Tier 2: raw edit distance, the coincidence bucket.
            let (tier, distance) = if query == known {
                (0, 0)
            } else if query.starts_with(&known) || known.starts_with(&query) {
                (1, edit_distance(&query, &known))
            } else {
                (2, edit_distance(&query, &known))
            };
            (tier, known.len(), distance, *name)
        })
        .collect();
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(b.1.cmp(&a.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.cmp(b.3))
    });
    scored
        .into_iter()
        .filter(|(tier, _, distance, _)| *tier <= 1 || *distance <= 4)
        .map(|(_, _, _, name)| name.to_string())
        .take(max)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpt_6_models_have_known_context_windows() {
        for id in [
            "gpt-6.1-sol",
            "gpt-6.2-sol",
            "openai/gpt-6.2-astra",
            "gpt-6-luna",
        ] {
            assert_eq!(context_window_tokens_for(id), Some(1_050_000), "{id}");
        }
    }

    #[test]
    fn gpt_6_standard_rates_produce_nonempty_cost_estimates() {
        for (id, input, cached, output) in [
            ("gpt-6.2-sol", 2.00, 0.10, 10.00),
            ("openai/gpt-6.1-sol", 2.00, 0.10, 10.00),
            ("gpt-6.2-astra", 8.00, 0.40, 40.00),
            ("gpt-6-luna", 0.10, 0.01, 0.50),
            ("gpt-6.1-terra", 1.0, 0.05, 5.0),
            ("gpt-6-astra", 10.0, 1.0, 50.0),
            ("gpt-6-sol", 2.0, 0.20, 10.0),
        ] {
            let estimate =
                pricing_for(id).map(|p| p.estimate_cost(200_000, 20_000, 100_000, 100_000));
            let expected = input * 0.1 + cached * 0.1 + output * 0.02;
            assert!(
                estimate.is_some_and(|cost| (cost - expected).abs() < 1e-12),
                "{id}: {estimate:?}"
            );
        }
    }

    #[test]
    fn retired_minimax_free_id_suggests_only_the_provider_replacement() {
        for id in [
            "minimax/minimax-m3.1-flash:free",
            " MiniMax/MiniMax-M3.1-Flash-20261019:FREE ",
        ] {
            assert_eq!(similar_model_names(id, 3), ["minimax/minimax-m3.1-flash"]);
            assert!(similar_model_names(id, 0).is_empty());
            assert_eq!(context_window_tokens_for(id), None);
        }
        assert_eq!(
            context_window_tokens_for("minimax/minimax-m3.1-flash"),
            Some(1_048_576)
        );
    }

    #[test]
    fn similar_model_names_prefers_the_family_of_a_stale_variant() {
        // The alpha-expiry case from telemetry: the provider retired
        // `z-ai/glm-5.3-flash`; the nearest catalog id is the same family.
        let near = similar_model_names("z-ai/glm-5.3-flash", 3);
        assert_eq!(near.first().map(String::as_str), Some("glm-5.3"));
        // Every suggestion is a real catalog id, and the vendor prefix the
        // request carried does not leak into the suggestions.
        assert!(near
            .iter()
            .all(|name| CATALOG.iter().any(|(id, _)| id == name)));
    }

    #[test]
    fn similar_model_names_suggests_nothing_for_unrelated_ids() {
        assert!(similar_model_names("stealth/space-bunny-alpha", 3).is_empty());
        assert!(similar_model_names("", 3).is_empty());
    }

    #[test]
    fn similar_model_names_caps_and_orders_by_distance() {
        let near = similar_model_names("deepseek-v4.1-pro", 2);
        assert_eq!(near.len(), 2);
        assert_eq!(near[0], "deepseek-v4.1");
    }

    #[test]
    fn deepseek_v4_family_is_one_million() {
        assert_eq!(
            context_window_tokens_for("deepseek-v4-flash"),
            Some(1_000_000)
        );
        assert_eq!(
            context_window_tokens_for("deepseek-v4-pro"),
            Some(1_000_000)
        );
        // The v4.1 refresh must not fall through the v4 entries to the global
        // default — the dotted name never prefix-matched `deepseek-v4-flash`.
        assert_eq!(
            context_window_tokens_for("deepseek-v4.1-flash"),
            Some(1_000_000)
        );
        assert_eq!(
            context_window_tokens_for("deepseek-v4.1-pro"),
            Some(1_000_000)
        );
        assert_eq!(
            context_window_tokens_for("deepseek/deepseek-v4.1-flash"),
            Some(1_000_000)
        );
    }

    #[test]
    fn matching_is_case_insensitive_and_suffix_tolerant() {
        assert_eq!(
            context_window_tokens_for("DeepSeek-V4-Flash"),
            Some(1_000_000)
        );
        assert_eq!(
            context_window_tokens_for("deepseek-v4-flash-0828"),
            Some(1_000_000)
        );
        assert_eq!(context_window_tokens_for("GLM-4.6-Flash"), Some(200_000));
        assert_eq!(
            context_window_tokens_for("Gemini-2.5-Flash"),
            Some(1_048_576)
        );
    }

    #[test]
    fn longest_prefix_wins() {
        // glm-4.6 must beat the shorter glm-4 entry.
        assert_eq!(context_window_tokens_for("glm-4.6-air"), Some(200_000));
        assert_eq!(context_window_tokens_for("glm-4.5-air"), Some(128_000));
        assert_eq!(context_window_tokens_for("glm-4-plus"), Some(128_000));
        // glm-5.2 must beat the shorter glm-5 entry.
        assert_eq!(context_window_tokens_for("glm-5.2-air"), Some(1_048_576));
        assert_eq!(context_window_tokens_for("glm-5.1-air"), Some(200_000));
    }

    #[test]
    fn vendor_prefixed_aggregator_ids_resolve_through_the_tail_segment() {
        // OpenRouter ids carry a vendor prefix the catalog doesn't key on.
        assert_eq!(
            context_window_tokens_for("deepseek/deepseek-v4-flash-0731"),
            Some(1_000_000)
        );
        assert_eq!(context_window_tokens_for("z-ai/glm-5.2"), Some(1_048_576));
        assert_eq!(
            context_window_tokens_for("google/gemini-2.5-pro"),
            Some(1_048_576)
        );
        assert_eq!(context_window_tokens_for("openai/gpt-4.1"), Some(1_047_576));
        // `~` marks OpenRouter warm variants; the tail still resolves.
        assert_eq!(
            context_window_tokens_for("~deepseek/deepseek-v4-flash-latest"),
            Some(1_000_000)
        );
    }

    #[test]
    fn unknown_models_with_vendor_prefixes_stay_unknown() {
        assert_eq!(context_window_tokens_for("openrouter/auto"), None);
        assert_eq!(context_window_tokens_for("qwen/qwen3-coder"), None);
    }

    #[test]
    fn deepseek_generic_aliases_track_the_v4_window() {
        // The generic API names resolve to the v4 1M backend per the official
        // docs — not the V3-era 128K.
        assert_eq!(context_window_tokens_for("deepseek-chat"), Some(1_000_000));
        assert_eq!(
            context_window_tokens_for("deepseek-reasoner"),
            Some(1_000_000)
        );
        // Dated and vendor-prefixed variants resolve through the same entries.
        assert_eq!(
            context_window_tokens_for("deepseek-chat-0828"),
            Some(1_000_000)
        );
        assert_eq!(
            context_window_tokens_for("deepseek/deepseek-reasoner"),
            Some(1_000_000)
        );
        // The retired coder alias keeps its historical 128K deliberately.
        assert_eq!(context_window_tokens_for("deepseek-coder"), Some(128_000));
    }

    #[test]
    fn known_families_resolve() {
        assert_eq!(context_window_tokens_for("deepseek-chat"), Some(1_000_000));
        assert_eq!(
            context_window_tokens_for("deepseek-reasoner"),
            Some(1_000_000)
        );
        assert_eq!(context_window_tokens_for("gpt-5-mini"), Some(400_000));
        assert_eq!(context_window_tokens_for("gpt-4.1"), Some(1_047_576));
        assert_eq!(context_window_tokens_for("o3-mini"), Some(200_000));
        assert_eq!(
            context_window_tokens_for("gemini-2.5-flash-lite"),
            Some(1_048_576)
        );
    }

    #[test]
    fn claude_family_resolves_at_200k() {
        // The dated/suffixed variants resolve through the family prefix.
        assert_eq!(
            context_window_tokens_for("claude-sonnet-4-5"),
            Some(200_000)
        );
        assert_eq!(
            context_window_tokens_for("claude-opus-4-1-20250805"),
            Some(200_000)
        );
        assert_eq!(context_window_tokens_for("claude-haiku-4-5"), Some(200_000));
        // Anthropic-style aliases and vendor-prefixed aggregator ids resolve
        // through the same entry.
        assert_eq!(
            context_window_tokens_for("claude-3-7-sonnet"),
            Some(200_000)
        );
        assert_eq!(
            context_window_tokens_for("anthropic/claude-sonnet-4-5"),
            Some(200_000)
        );
    }

    #[test]
    fn opencode_go_families_resolve() {
        // The OpenCode Go catalog's bare ids resolve through the vendor
        // families; values from the endpoint's models.dev listing
        // cross-checked against the vendor rows.
        assert_eq!(context_window_tokens_for("mimo-v2.6-pro"), Some(1_048_576));
        assert_eq!(
            context_window_tokens_for("mimo-v2.6-flash"),
            Some(1_048_576)
        );
        assert_eq!(context_window_tokens_for("mimo-v2.5"), Some(1_048_576));
        assert_eq!(context_window_tokens_for("mimo-v2-pro"), Some(1_048_576));
        // The omni multimodal variant must beat the family entry.
        assert_eq!(context_window_tokens_for("mimo-v2-omni"), Some(262_144));
        assert_eq!(context_window_tokens_for("deepseek-flash"), Some(1_000_000));
        assert_eq!(context_window_tokens_for("kimi-k3"), Some(1_048_576));
        assert_eq!(context_window_tokens_for("kimi-k2.7-code"), Some(262_144));
        assert_eq!(context_window_tokens_for("kimi-k2.5"), Some(262_144));
        assert_eq!(context_window_tokens_for("minimax-m3"), Some(1_048_576));
        assert_eq!(context_window_tokens_for("minimax-m2.7"), Some(204_800));
        assert_eq!(context_window_tokens_for("qwen3.8-flash"), Some(1_000_000));
        assert_eq!(context_window_tokens_for("qwen3.8-max"), Some(1_000_000));
        assert_eq!(context_window_tokens_for("qwen3.7-plus"), Some(1_000_000));
        assert_eq!(context_window_tokens_for("qwen3.6-plus"), Some(1_000_000));
        // The Go tier serves 3.5-plus at 256k even though Alibaba's own API
        // lists 1M — the serving endpoint's number wins.
        assert_eq!(context_window_tokens_for("qwen3.5-plus"), Some(262_144));
        assert_eq!(context_window_tokens_for("grok-4.5"), Some(500_000));
        assert_eq!(context_window_tokens_for("grok-4.7"), Some(500_000));
        assert_eq!(context_window_tokens_for("longcat-2.0"), Some(1_000_000));
        assert_eq!(context_window_tokens_for("hy3-preview"), Some(256_000));
        assert_eq!(context_window_tokens_for("hy4-preview"), Some(1_024_000));
        assert_eq!(
            context_window_tokens_for("muse-spark-1.3-contributor"),
            Some(1_048_576)
        );
        assert_eq!(context_window_tokens_for("omen-alpha"), Some(500_000));
        // Aggregator vendor prefixes resolve through the tail segment.
        assert_eq!(
            context_window_tokens_for("xiaomi/mimo-v2.6-pro"),
            Some(1_048_576)
        );
    }

    #[test]
    fn gpt_5_6_generation_widens_the_window() {
        // 5.6 (sol/terra/luna) serves 1.05M — the longest-prefix match must
        // beat the gpt-5 family's 400k.
        assert_eq!(context_window_tokens_for("gpt-5.6-luna"), Some(1_050_000));
        assert_eq!(context_window_tokens_for("gpt-5.6-sol"), Some(1_050_000));
    }

    #[test]
    fn unknown_models_return_none() {
        assert_eq!(context_window_tokens_for("llama-3.3-70b"), None);
        assert_eq!(context_window_tokens_for("qwen3-coder"), None);
        assert_eq!(context_window_tokens_for(""), None);
        assert_eq!(context_window_tokens_for("   "), None);
    }

    #[test]
    fn pricing_resolves_by_family_with_longest_prefix() {
        let opus = pricing_for("claude-opus-4-1-20250805").expect("known family");
        assert_eq!(opus.input_per_mtok, 15.0);
        assert_eq!(opus.output_per_mtok, 75.0);
        // haiku must not absorb the sonnet entry — the family prefixes are
        // distinct rows because Anthropic prices them apart.
        let haiku = pricing_for("claude-haiku-4-5").expect("known family");
        assert_eq!(haiku.input_per_mtok, 1.0);
        // gpt-5-mini must beat the shorter gpt-5 prefix.
        let mini = pricing_for("gpt-5-mini-2025").expect("known family");
        assert_eq!(mini.input_per_mtok, 0.25);
        let gpt5 = pricing_for("gpt-5-luna").expect("known family");
        assert_eq!(gpt5.input_per_mtok, 1.25);
        // Vendor-prefixed aggregator ids resolve through the tail.
        let glm_via_tail = pricing_for("anthropic/claude-sonnet-4-5");
        assert_eq!(glm_via_tail.map(|p| p.input_per_mtok), Some(3.0));
    }

    #[test]
    fn pricing_stays_none_where_the_list_price_is_unambiguous_or_unknown() {
        // The window catalog knows deepseek/glm/qwen; the pricing catalog
        // deliberately does not — price via the [cost] override instead.
        assert_eq!(pricing_for("deepseek-chat"), None);
        assert_eq!(pricing_for("z-ai/glm-5.2"), None);
        assert_eq!(pricing_for("qwen3.8-flash"), None);
        assert_eq!(pricing_for("claude-future-model-9"), None);
        assert_eq!(pricing_for(""), None);
    }

    #[test]
    fn pricing_revision_is_deterministic_and_marks_unreported_cache() {
        let with_cache = Pricing {
            input_per_mtok: 3.0,
            cached_input_per_mtok: Some(0.30),
            output_per_mtok: 15.0,
        };
        assert_eq!(with_cache.revision(), "p1:3.0:0.3:15.0");
        assert_eq!(with_cache.revision(), with_cache.revision());
        let no_cache = Pricing {
            input_per_mtok: 0.042,
            cached_input_per_mtok: None,
            output_per_mtok: 0.0,
        };
        assert_eq!(no_cache.revision(), "p1:0.042:-:0.0");
        assert_ne!(with_cache.revision(), no_cache.revision());
    }

    #[test]
    fn estimate_cost_charges_the_reported_split_at_its_own_rate() {
        let pricing = Pricing {
            input_per_mtok: 3.0,
            cached_input_per_mtok: Some(0.30),
            output_per_mtok: 15.0,
        };
        // 1M miss + 0 out at input rate = $3.00 exactly.
        let full_price = pricing.estimate_cost(1_000_000, 0, 0, 1_000_000);
        assert!((full_price - 3.0).abs() < 1e-9);
        // 1M cached + 0 out at the cache-read rate = $0.30.
        let all_cached = pricing.estimate_cost(1_000_000, 0, 1_000_000, 0);
        assert!((all_cached - 0.30).abs() < 1e-9);
        // Mixed: 500k miss + 400k cached + 100k unclassified (charges input)
        // + 100k completion.
        let mixed = pricing.estimate_cost(1_000_000, 100_000, 400_000, 500_000);
        let expected = (500_000f64 + 100_000f64) * 3.0 + 400_000f64 * 0.30 + 100_000f64 * 15.0;
        assert!((mixed - expected / 1_000_000.0).abs() < 1e-12);
    }

    #[test]
    fn estimate_cost_without_a_breakdown_is_the_full_price_upper_bound() {
        let pricing = Pricing {
            input_per_mtok: 1.25,
            cached_input_per_mtok: Some(0.125),
            output_per_mtok: 10.0,
        };
        // No split reported: both split terms 0, whole prompt at input rate.
        let cost = pricing.estimate_cost(800_000, 20_000, 0, 0);
        let expected = (800_000f64 * 1.25 + 20_000f64 * 10.0) / 1_000_000.0;
        assert!((cost - expected).abs() < 1e-12);
        // Never negative, never zero for nonzero usage.
        assert!(cost > 0.0);
        assert_eq!(pricing.estimate_cost(0, 0, 0, 0), 0.0);
    }

    #[test]
    fn estimate_cost_falls_back_to_the_input_rate_when_cache_rate_is_unknown() {
        let pricing = Pricing {
            input_per_mtok: 2.0,
            cached_input_per_mtok: None,
            output_per_mtok: 8.0,
        };
        // Cached tokens still charge something — at input, the honest upper
        // bound, never free.
        let cost = pricing.estimate_cost(1_000_000, 0, 1_000_000, 0);
        assert!((cost - 2.0).abs() < 1e-9);
    }

    #[test]
    fn cached_rates_never_exceed_the_input_rate_they_modify() {
        // A cache read cheaper than free or pricier than input is a
        // transcription error in the catalog — catch it here, not on a bill.
        for (prefix, pricing) in PRICING_CATALOG {
            assert!(
                pricing.input_per_mtok >= 0.0 && pricing.output_per_mtok >= 0.0,
                "{prefix}: negative price"
            );
            if let Some(cached) = pricing.cached_input_per_mtok {
                assert!(
                    cached >= 0.0 && cached <= pricing.input_per_mtok,
                    "{prefix}: cached rate {cached} outside [0, {}]",
                    pricing.input_per_mtok
                );
            }
        }
    }
}
