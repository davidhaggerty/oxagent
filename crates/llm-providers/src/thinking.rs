//! Outbound thinking control: the per-provider-family wire-style matrix.
//!
//! One stored level ([`ReasoningEffort`]) maps onto whichever request-body
//! dialect the provider family accepts — GLM's `thinking.type` toggle, Qwen's
//! `enable_thinking`, DeepSeek's `thinking` object (and its legacy model-name
//! pair), OpenAI-style `reasoning_effort`, OpenRouter's `reasoning.effort`,
//! numeric 0–100 effort scales, and the Anthropic Messages budget shape. The
//! style is resolved per request from an explicit `thinking_style` config pin,
//! then the OpenCode Go gateway (its one uniform dialect), then the endpoint
//! host, then the model-name prefix, and finally
//! [`ThinkingStyle::None`]: an unrecognized server never gets thinking keys
//! injected, because strict OpenAI-compatible servers reject unknown body
//! keys.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared::ReasoningEffort;

use super::ApiMode;

/// Which request-body dialect a provider family accepts for thinking control.
/// Configured explicitly via `thinking_style` on a profile or connection; when
/// unset, resolved by [`resolve_thinking_style`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingStyle {
    /// GLM's pre-5.3 toggle (Z.AI / bigmodel.cn hosts, `glm-*` models):
    /// `thinking: {"type": "enabled" | "disabled"}`.
    GlmToggle,
    /// GLM-5.3-family models (`glm-5.3*`, flash included): reasoning is
    /// always on — the API rejects `thinking.type: "disabled"` — and effort
    /// rides a top-level `reasoning_effort: "low"|"high"|"max"` beside
    /// `thinking: {"type": "enabled"}`. The vendor's own migration for a
    /// `disabled` caller is enabled + `low`, which is also how `Off` maps
    /// here: the surface has no off shape, and absence would serve the
    /// vendor default (`max`). (The Anthropic-protocol endpoint carries the
    /// same levels as `output_config.effort`; that wire resolves to
    /// [`ThinkingStyle::MessagesBudget`] before detection, unchanged.)
    GlmEffort,
    /// Qwen (DashScope hosts, `qwen*` models): `enable_thinking: true|false`.
    QwenToggle,
    /// DeepSeek's current API (`api.deepseek.com`, V4-family): the `thinking`
    /// object — `{"type": "enabled", "reasoning_effort": "low"|"high"}` with
    /// off as `{"type": "disabled"}`. The API accepts
    /// `none|low|high|max` and itself aliases `minimal → low`,
    /// `medium → high`; the harness maps the same way and does not model
    /// `max`. Host-detected only — a reseller naming its models `deepseek-*`
    /// serves no such dialect.
    DeepseekThinking,
    /// DeepSeek's V3-era control surface, kept for endpoints that only speak
    /// the sibling-pair aliases: the model name is the control — off →
    /// `deepseek-chat`, any level → `deepseek-reasoner`.
    DeepseekModel,
    /// OpenRouter: `reasoning: {"effort": "<level>"}`, with off as
    /// `reasoning: {"enabled": false}` — the one effort-shaped dialect whose
    /// wire carries a real off key.
    OpenrouterEffort,
    /// OpenAI-style `reasoning_effort: "<level>"` (`gpt-5*`, `o3*`, `o4*`,
    /// and every model on the OpenCode Go gateway — its uniform surface).
    Effort,
    /// OpenAI Responses API: the nested `reasoning: {"effort": "<level>"}`
    /// object, not the chat-completions `reasoning_effort` string. Resolved
    /// for every `api_mode = responses` profile without a more specific pin,
    /// the way the Messages wire resolves [`ThinkingStyle::MessagesBudget`] —
    /// the mode is a statement about the wire, and this is that wire's one
    /// known thinking dialect. Off and the unset level are absence: the field
    /// carries no disable value.
    ResponsesEffort,
    /// A numeric 0–100 effort scale emitted as `reasoning_effort: <number>`
    /// (off=0, minimal=25, low=50, medium=75, high=100). **Never
    /// auto-detected** — no harness-known family documents a numeric dialect;
    /// this exists as the operator's explicit pin for an endpoint they know
    /// accepts one. Strict servers that reject a numeric `reasoning_effort`
    /// never see it unless the operator pinned this style.
    NumericEffort,
    /// Anthropic Messages wire: `thinking: {"type": "enabled",
    /// "budget_tokens": N}`. Requires the temperature key to be absent and
    /// `max_tokens` above the budget — the Messages builder handles both when
    /// this style is active.
    MessagesBudget,
    /// Emit nothing, whatever the endpoint or model — the operator's pin when
    /// auto-detection would pick a style the server rejects. This is also the
    /// resolution for anything unrecognized, so a knob never ships to a family
    /// the harness does not know.
    #[default]
    None,
}

impl ThinkingStyle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GlmToggle => "glm_toggle",
            Self::GlmEffort => "glm_effort",
            Self::QwenToggle => "qwen_toggle",
            Self::DeepseekThinking => "deepseek_thinking",
            Self::DeepseekModel => "deepseek_model",
            Self::OpenrouterEffort => "openrouter_effort",
            Self::Effort => "effort",
            Self::ResponsesEffort => "responses_effort",
            Self::NumericEffort => "numeric_effort",
            Self::MessagesBudget => "messages_budget",
            Self::None => "none",
        }
    }

    /// Parse the stored/wire string form (SQLite columns, TOML via serde).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "glm_toggle" => Some(Self::GlmToggle),
            "glm_effort" => Some(Self::GlmEffort),
            "qwen_toggle" => Some(Self::QwenToggle),
            "deepseek_thinking" => Some(Self::DeepseekThinking),
            "deepseek_model" => Some(Self::DeepseekModel),
            "openrouter_effort" => Some(Self::OpenrouterEffort),
            "effort" => Some(Self::Effort),
            "responses_effort" => Some(Self::ResponsesEffort),
            "numeric_effort" => Some(Self::NumericEffort),
            "messages_budget" => Some(Self::MessagesBudget),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// The UI-facing control granularity a resolved style supports. Rides the
/// provider-config profiles payload so the desktop adapts or hides the
/// thinking picker without re-implementing detection in JS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingControlShape {
    /// No known style — the picker is hidden and nothing is emitted.
    #[default]
    None,
    /// Two states (off/on); every non-off level collapses to on.
    Toggle,
    /// Two states expressed by swapping the model name.
    ModelPair,
    /// Discrete effort levels (off/minimal/low/medium/high/max).
    Effort,
}

/// The control shape a style presents. `effort`-shaped styles show level
/// lists; toggle- and pair-shaped styles collapse every non-off level to "on".
pub fn control_shape(style: ThinkingStyle) -> ThinkingControlShape {
    match style {
        ThinkingStyle::None => ThinkingControlShape::None,
        ThinkingStyle::GlmToggle | ThinkingStyle::QwenToggle => ThinkingControlShape::Toggle,
        ThinkingStyle::DeepseekModel => ThinkingControlShape::ModelPair,
        ThinkingStyle::GlmEffort
        | ThinkingStyle::DeepseekThinking
        | ThinkingStyle::OpenrouterEffort
        | ThinkingStyle::Effort
        | ThinkingStyle::ResponsesEffort
        | ThinkingStyle::NumericEffort
        | ThinkingStyle::MessagesBudget => ThinkingControlShape::Effort,
    }
}

/// The effort levels a style's wire actually accepts, in display order — the
/// per-profile `thinking_levels` the desktop renders instead of a hardcoded
/// list, so a GLM-5.3 profile offers exactly low/high/max and an OpenAI-style
/// profile never offers a max tier its API 400s on. Empty for non-effort
/// shapes (toggle/pair collapse to Off/On; `none` hides the picker). The
/// stored [`ReasoningEffort`] still spans every level: dialects fold the ones
/// they lack at emission (see [`glm_effort_level`] / [`deepseek_thinking_level`]).
pub fn control_levels(style: ThinkingStyle) -> &'static [&'static str] {
    match style {
        ThinkingStyle::GlmEffort => &["low", "high", "max"],
        ThinkingStyle::DeepseekThinking => &["off", "low", "high", "max"],
        ThinkingStyle::OpenrouterEffort => &["off", "minimal", "low", "medium", "high", "max"],
        ThinkingStyle::Effort
        | ThinkingStyle::ResponsesEffort
        | ThinkingStyle::NumericEffort
        | ThinkingStyle::MessagesBudget => &["off", "minimal", "low", "medium", "high"],
        ThinkingStyle::GlmToggle
        | ThinkingStyle::QwenToggle
        | ThinkingStyle::DeepseekModel
        | ThinkingStyle::None => &[],
    }
}

/// The session thinking pin carried across a model switch, re-expressed on the
/// destination dialect's ladder. A pin resting on the OLD dialect's ceiling
/// ("as hard as this wire goes" — `high` on the OpenAI-style ladder) moves to
/// the NEW dialect's ceiling (`max` where the tier exists), so switching
/// models keeps the session thinking at the same intensity instead of
/// silently dropping a tier. Every other level rides verbatim: `off` and
/// `minimal` keep their off-shape intent, a level the new ladder offers stays
/// put (`high` is a real GLM rung when it did not cap the old dialect), and a
/// dialect without a level ladder (toggle/pair/none) never touches the pin.
pub fn remap_effort_pin_for_style_change(
    previous: ThinkingStyle,
    next: ThinkingStyle,
    pin: ReasoningEffort,
) -> ReasoningEffort {
    match (style_ceiling(previous), style_ceiling(next)) {
        (Some(previous_ceiling), Some(next_ceiling))
            if previous_ceiling != next_ceiling && pin == previous_ceiling =>
        {
            next_ceiling
        }
        _ => pin,
    }
}

/// A dialect's top effort level — the last rung of its wire-accepted ladder.
/// `None` for the shapes without a level list (toggle/pair collapse to Off/On;
/// `none` emits nothing), which the pin remap treats as "leave the pin alone".
fn style_ceiling(style: ThinkingStyle) -> Option<ReasoningEffort> {
    control_levels(style)
        .last()
        .and_then(|level| ReasoningEffort::parse(level))
}

/// The level an endpoint applies ON ITS OWN when the harness emits nothing —
/// no profile knob and no session override, so the body carries no thinking
/// key and the vendor's own default runs. It is the one number a control
/// surface can name instead of "the model decides", so a level a picker shows
/// is a vendor fact, never a guess.
///
/// `None` where the harness cannot know it, and the surface then names the
/// actor instead of inventing a level: the OpenAI-style `effort` wire and
/// OpenRouter's `reasoning.effort` both default per MODEL (OpenRouter
/// publishes `reasoning.default` only in its own model list, and revisions
/// within one family need not agree), and an operator-pinned
/// `numeric_effort` names no vendor at all.
///
/// `model` is the configured model string: the `deepseek_model` pair's control
/// IS the model name, so its default is the side the profile already points at.
pub fn control_default(style: ThinkingStyle, model: &str) -> Option<ReasoningEffort> {
    match style {
        // Absence serves the vendor-default effort `max` — the reason every
        // configured level emits explicitly on this wire.
        ThinkingStyle::GlmEffort => Some(ReasoningEffort::Max),
        // DeepSeek's own documentation: thinking mode is enabled by default
        // and the default effort is `high`.
        ThinkingStyle::DeepseekThinking => Some(ReasoningEffort::High),
        // Both toggles default to thinking ON (Z.AI enables the pre-5.3
        // toggle server-side; DashScope's `enable_thinking` defaults true).
        // The wire carries no level, so any non-off level reads as On.
        ThinkingStyle::GlmToggle | ThinkingStyle::QwenToggle => Some(ReasoningEffort::Medium),
        ThinkingStyle::DeepseekModel => Some(if model == DEEPSEEK_REASONER_MODEL {
            ReasoningEffort::Medium
        } else {
            ReasoningEffort::Off
        }),
        // Extended thinking is opt-in on the Messages wire: no `thinking` key
        // means no thinking, so absence really is Off here.
        ThinkingStyle::MessagesBudget => Some(ReasoningEffort::Off),
        ThinkingStyle::Effort
        | ThinkingStyle::ResponsesEffort
        | ThinkingStyle::OpenrouterEffort
        | ThinkingStyle::NumericEffort
        | ThinkingStyle::None => None,
    }
}

/// DeepSeek's thinking control surface is the model name itself: the pair is
/// canonical (`deepseek-chat` = non-thinking, `deepseek-reasoner` = thinking),
/// and the off-side model is the fallback for the other member of the pair.
pub const DEEPSEEK_CHAT_MODEL: &str = "deepseek-chat";
/// The thinking side of the DeepSeek sibling pair.
pub const DEEPSEEK_REASONER_MODEL: &str = "deepseek-reasoner";

/// Resolve the effective style: explicit configuration wins, then the
/// OpenCode Go gateway, then the endpoint host, then the model-name prefix,
/// then [`ThinkingStyle::None`]. `api_mode = messages` resolves to
/// [`ThinkingStyle::MessagesBudget`] and `api_mode = responses` to
/// [`ThinkingStyle::ResponsesEffort`] when nothing more specific is pinned —
/// each wire's one known dialect.
pub fn resolve_thinking_style(
    explicit: Option<ThinkingStyle>,
    base_url: &str,
    model: &str,
    api_mode: ApiMode,
) -> ThinkingStyle {
    if let Some(style) = explicit {
        return style;
    }
    if api_mode == ApiMode::Messages {
        return ThinkingStyle::MessagesBudget;
    }
    if api_mode == ApiMode::Responses {
        return ThinkingStyle::ResponsesEffort;
    }
    if is_opencode_go_endpoint(base_url) {
        return ThinkingStyle::Effort;
    }
    detect_from_host(&host_of(base_url), model)
        .or_else(|| detect_from_model(model))
        .unwrap_or(ThinkingStyle::None)
}

/// The request-body changes a resolved style + level produce. `fields` merge
/// after raw `request_options` (the first-class knob outranks the raw escape
/// hatch for the keys it owns); `model_override` replaces the request's model
/// string; `omit_temperature` drops the temperature key (Anthropic extended
/// thinking rejects any temperature ≠ 1).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThinkingEmission {
    pub fields: Vec<(String, Value)>,
    pub model_override: Option<String>,
    pub omit_temperature: bool,
}

impl ThinkingEmission {
    /// Whether the body needs the merge path at all. An empty emission keeps
    /// today's single-pass serialization and byte-identical bodies.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.model_override.is_none() && !self.omit_temperature
    }
}

/// Compute the emission for a style + level against a configured model.
/// `None` level (nothing configured anywhere) always produces an empty
/// emission — absence preserves byte-identical bodies for every existing
/// profile. `Some(Off)` produces the style's off-shape: absence for the
/// OpenAI-style effort wire (its API has no off value), `enabled: false` for
/// OpenRouter, the explicit disabled payload for toggles, the non-thinking
/// sibling model for DeepSeek.
pub fn emission_for(
    style: ThinkingStyle,
    effort: Option<ReasoningEffort>,
    model: &str,
) -> ThinkingEmission {
    let Some(effort) = effort else {
        return ThinkingEmission::default();
    };
    let off = effort == ReasoningEffort::Off;
    match style {
        ThinkingStyle::None => ThinkingEmission::default(),
        ThinkingStyle::Effort => {
            if off {
                // Effort styles express off as absence — never an unknown
                // enum value on the wire.
                ThinkingEmission::default()
            } else {
                ThinkingEmission {
                    fields: vec![(
                        "reasoning_effort".to_string(),
                        json!(effort.effort_wire_value()),
                    )],
                    ..ThinkingEmission::default()
                }
            }
        }
        ThinkingStyle::ResponsesEffort => {
            if off {
                // Absence: the Responses reasoning field has no disable
                // value, and an unknown enum value is a hard 400.
                ThinkingEmission::default()
            } else {
                ThinkingEmission {
                    fields: vec![(
                        "reasoning".to_string(),
                        json!({"effort": effort.effort_wire_value()}),
                    )],
                    ..ThinkingEmission::default()
                }
            }
        }
        ThinkingStyle::OpenrouterEffort => {
            let field = if off {
                // OpenRouter's only disable key: absence would serve the
                // endpoint default, which for reasoning-default-on models
                // (e.g. the stealth/* catalog) keeps thinking alive.
                json!({"enabled": false})
            } else if effort == ReasoningEffort::Max {
                // OpenRouter forwards the vendor tier verbatim — probed live
                // against deepseek-v4.1-flash: `reasoning {"effort": "max"}`
                // returns 200 with reasoning tokens billed.
                json!({"effort": "max"})
            } else {
                json!({"effort": effort.effort_wire_value()})
            };
            ThinkingEmission {
                fields: vec![("reasoning".to_string(), field)],
                ..ThinkingEmission::default()
            }
        }
        ThinkingStyle::NumericEffort => ThinkingEmission {
            // Every level emits explicitly, off included: a numeric scale's 0
            // is the only way to say "no reasoning" — absence would fall back
            // to the server's own default, whatever that is.
            fields: vec![(
                "reasoning_effort".to_string(),
                json!(numeric_effort_value(effort)),
            )],
            ..ThinkingEmission::default()
        },
        ThinkingStyle::GlmToggle => ThinkingEmission {
            fields: vec![(
                "thinking".to_string(),
                json!({"type": if off { "disabled" } else { "enabled" }}),
            )],
            ..ThinkingEmission::default()
        },
        ThinkingStyle::GlmEffort => ThinkingEmission {
            // Every configured level — Off included — emits: the 5.3 API
            // rejects `disabled`, and absence would fall back to the vendor
            // default effort (max), the opposite of what an Off caller wants.
            // The vendor's documented migration for `disabled` callers is
            // enabled + low, which is exactly the Off mapping here.
            fields: vec![
                ("thinking".to_string(), json!({"type": "enabled"})),
                (
                    "reasoning_effort".to_string(),
                    json!(glm_effort_level(effort)),
                ),
            ],
            ..ThinkingEmission::default()
        },
        ThinkingStyle::QwenToggle => ThinkingEmission {
            fields: vec![("enable_thinking".to_string(), json!(!off))],
            ..ThinkingEmission::default()
        },
        ThinkingStyle::DeepseekThinking => ThinkingEmission {
            fields: vec![(
                "thinking".to_string(),
                if off {
                    json!({"type": "disabled"})
                } else {
                    json!({
                        "type": "enabled",
                        "reasoning_effort": deepseek_thinking_level(effort),
                    })
                },
            )],
            ..ThinkingEmission::default()
        },
        ThinkingStyle::DeepseekModel => {
            let sibling = deepseek_sibling_model(effort).to_string();
            if sibling == model {
                ThinkingEmission::default()
            } else {
                ThinkingEmission {
                    model_override: Some(sibling),
                    ..ThinkingEmission::default()
                }
            }
        }
        ThinkingStyle::MessagesBudget => {
            if off {
                ThinkingEmission::default()
            } else {
                ThinkingEmission {
                    fields: vec![(
                        "thinking".to_string(),
                        json!({"type": "enabled", "budget_tokens": messages_budget_tokens(effort)}),
                    )],
                    omit_temperature: true,
                    ..ThinkingEmission::default()
                }
            }
        }
    }
}

/// The completion cap a Messages request carries when the operator sets no
/// `request_options` `max_tokens`. One name for the one number the wire
/// fallback and the thinking raise must agree on; the compaction reserve's
/// documented default is sized to cover it (see
/// `shared::compaction::DEFAULT_COMPACTION_RESERVE_TOKENS`).
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 4096;

/// The Anthropic Messages `budget_tokens` for a level. `Off` never reaches
/// this map (the off-shape is absence), so it folds into the highest budget.
fn messages_budget_tokens(effort: ReasoningEffort) -> u64 {
    match effort {
        ReasoningEffort::Minimal => 1024,
        ReasoningEffort::Low => 2048,
        ReasoningEffort::Medium => 8192,
        ReasoningEffort::High | ReasoningEffort::Max | ReasoningEffort::Off => 24576,
    }
}

/// The minimum `max_tokens` a Messages request must carry so the thinking
/// budget fits (`budget_tokens < max_tokens` is a wire requirement). The
/// builder raises its `max_tokens` to at least budget +
/// `DEFAULT_MAX_OUTPUT_TOKENS` when this style emits.
pub fn messages_min_max_tokens(effort: ReasoningEffort) -> u64 {
    messages_budget_tokens(effort) + DEFAULT_MAX_OUTPUT_TOKENS
}

/// The DeepSeek sibling model for a level: any non-off level thinks
/// (`deepseek-reasoner`), off (and the unset default) stays on the
/// non-thinking model.
pub fn deepseek_sibling_model(effort: ReasoningEffort) -> &'static str {
    if effort == ReasoningEffort::Off {
        DEEPSEEK_CHAT_MODEL
    } else {
        DEEPSEEK_REASONER_MODEL
    }
}

/// The top-level `reasoning_effort` string the GLM-5.3 API accepts. The
/// surface has no off or minimal tier and no medium: `Off` maps to the
/// vendor's documented disabled-migration (enabled + low), and the harness
/// levels the API lacks fold onto their neighbors — minimal → low,
/// medium → high.
fn glm_effort_level(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Off | ReasoningEffort::Minimal | ReasoningEffort::Low => "low",
        ReasoningEffort::Medium | ReasoningEffort::High => "high",
        ReasoningEffort::Max => "max",
    }
}

/// The `thinking.reasoning_effort` string DeepSeek's API accepts. The API's
/// own aliasing folds the lower harness levels onto it: `minimal` maps to
/// `low` and `medium` to `high`; `max` is the vendor's own top tier.
fn deepseek_thinking_level(effort: ReasoningEffort) -> &'static str {
    match effort {
        ReasoningEffort::Minimal | ReasoningEffort::Low => "low",
        ReasoningEffort::Medium | ReasoningEffort::High | ReasoningEffort::Off => "high",
        ReasoningEffort::Max => "max",
    }
}

/// The numeric effort value for [`ThinkingStyle::NumericEffort`]: a uniform
/// quarter scale off=0, minimal=25, low=50, medium=75, high/max=100.
pub fn numeric_effort_value(effort: ReasoningEffort) -> u64 {
    match effort {
        ReasoningEffort::Off => 0,
        ReasoningEffort::Minimal => 25,
        ReasoningEffort::Low => 50,
        ReasoningEffort::Medium => 75,
        ReasoningEffort::High | ReasoningEffort::Max => 100,
    }
}

/// A provider's effective outbound thinking configuration — what a request
/// built right now would emit. Returned by
/// [`crate::LLMProvider::thinking_state`] so run auditing can record the
/// resolved style + level next to the model without re-deriving them from
/// config. `effort` is `None` when nothing is configured anywhere (nothing
/// is emitted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThinkingState {
    pub style: ThinkingStyle,
    pub effort: Option<ReasoningEffort>,
}

/// Extract the host (lowercased) from a base URL: scheme-stripped, path- and
/// port-stripped, userinfo-stripped.
fn host_of(base_url: &str) -> String {
    let rest = base_url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(base_url);
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    host.split(':').next().unwrap_or(host).to_ascii_lowercase()
}

/// Host-suffix match: `api.deepseek.com` matches `deepseek.com`, but a host
/// that merely *contains* the needle (`pizz.ai`) does not match `z.ai`.
fn host_is(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

fn detect_from_host(host: &str, model: &str) -> Option<ThinkingStyle> {
    // DashScope's international endpoint is dashscope-intl.aliyuncs.com, so
    // the label prefix rather than a suffix match.
    if host_is(host, "z.ai") || host_is(host, "bigmodel.cn") {
        // The GLM family split rides the model, not the host: 5.3-family
        // models speak the always-on effort surface, everything else the
        // enabled/disabled toggle.
        Some(if is_glm_effort_model(model) {
            ThinkingStyle::GlmEffort
        } else {
            ThinkingStyle::GlmToggle
        })
    } else if host.starts_with("dashscope") {
        Some(ThinkingStyle::QwenToggle)
    } else if host_is(host, "deepseek.com") {
        // The vendor's own API speaks the current V4 `thinking` object; the
        // legacy sibling-pair aliases still resolve there but the object
        // dialect is the richer control (real levels, not just on/off).
        Some(ThinkingStyle::DeepseekThinking)
    } else if host_is(host, "openrouter.ai") {
        Some(ThinkingStyle::OpenrouterEffort)
    } else {
        None
    }
}

/// Whether a model name is GLM-5.3-family (flash included) — the GLMs whose
/// API dropped the disabled toggle for the low/high/max effort surface.
fn is_glm_effort_model(model: &str) -> bool {
    model.to_ascii_lowercase().starts_with("glm-5.3")
}

/// The OpenCode Go gateway (`opencode.ai/zen/go`): one uniform OpenAI-style
/// `reasoning_effort` surface across its whole aggregator catalog — probed
/// per family (glm, deepseek-flash, kimi-k3, qwen3.8-flash, mimo, hy4,
/// longcat, minimax all accept it and modulate their reasoning), which the
/// vendor dialects the model-prefix arms encode are not. Path-scoped so the
/// sibling Zen paths on the same host keep the model-prefix detection.
fn is_opencode_go_endpoint(base_url: &str) -> bool {
    host_is(&host_of(base_url), "opencode.ai") && base_url.to_ascii_lowercase().contains("/zen/go")
}

/// Model-name detection. Every arm but DeepSeek emits a *body parameter* the
/// endpoint ignores when it doesn't know it; the DeepSeek style instead
/// rewrites the request's model to the sibling alias, which is only safe where
/// that alias exists — DeepSeek's own API (host-detected) or an endpoint
/// already configured with one of the pair. A reseller that merely names its
/// own snapshots `deepseek-*` (`deepseek-v4.1-flash` on aggregators,
/// `deepseek/deepseek-v4-flash-0731` on OpenRouter) serves no
/// `deepseek-reasoner`, so swapping there fails the request outright — the
/// OpenCode Go gateway short-circuits this arm entirely (uniform effort
/// surface, see [`is_opencode_go_endpoint`]); elsewhere, an operator who
/// knows the alias exists on such an endpoint can still pin `thinking_style`
/// explicitly.
fn detect_from_model(model: &str) -> Option<ThinkingStyle> {
    let model = model.to_ascii_lowercase();
    if is_glm_effort_model(&model) {
        Some(ThinkingStyle::GlmEffort)
    } else if model.starts_with("glm-") {
        Some(ThinkingStyle::GlmToggle)
    } else if model.starts_with("qwen") {
        Some(ThinkingStyle::QwenToggle)
    } else if is_deepseek_alias(&model) {
        Some(ThinkingStyle::DeepseekModel)
    } else if model.starts_with("gpt-5") || model.starts_with("o3") || model.starts_with("o4") {
        Some(ThinkingStyle::Effort)
    } else {
        None
    }
}

/// Whether a configured model name is one of the canonical DeepSeek aliases
/// (the names the sibling swap moves between).
fn is_deepseek_alias(model: &str) -> bool {
    model == DEEPSEEK_CHAT_MODEL || model == DEEPSEEK_REASONER_MODEL
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_pin_remap_follows_the_ceiling_across_dialects() {
        // The operator contract: `high` caps the OpenAI-style ladder, so a
        // switch to a max-capable dialect promotes it; `max` landing on a
        // max-less dialect re-stores as that dialect's ceiling. Levels below
        // the ceiling, and identical ceilings, ride verbatim.
        let effort = ThinkingStyle::Effort;
        let glm = ThinkingStyle::GlmEffort;
        let openrouter = ThinkingStyle::OpenrouterEffort;
        assert_eq!(
            remap_effort_pin_for_style_change(effort, glm, ReasoningEffort::High),
            ReasoningEffort::Max
        );
        assert_eq!(
            remap_effort_pin_for_style_change(glm, effort, ReasoningEffort::Max),
            ReasoningEffort::High
        );
        // `high` is a real GLM rung when it did not cap the old dialect
        // (OpenRouter's ceiling is `max`), so it stays put.
        assert_eq!(
            remap_effort_pin_for_style_change(openrouter, glm, ReasoningEffort::High),
            ReasoningEffort::High
        );
        // Same ceiling on both sides: nothing to re-express.
        assert_eq!(
            remap_effort_pin_for_style_change(glm, openrouter, ReasoningEffort::Max),
            ReasoningEffort::Max
        );
        assert_eq!(
            remap_effort_pin_for_style_change(effort, effort, ReasoningEffort::High),
            ReasoningEffort::High
        );
        // Off keeps its off-shape intent; the dialect folds it at emission.
        assert_eq!(
            remap_effort_pin_for_style_change(effort, glm, ReasoningEffort::Off),
            ReasoningEffort::Off
        );
        // Dialects without a level ladder never touch the pin.
        assert_eq!(
            remap_effort_pin_for_style_change(ThinkingStyle::None, glm, ReasoningEffort::High),
            ReasoningEffort::High
        );
        assert_eq!(
            remap_effort_pin_for_style_change(
                effort,
                ThinkingStyle::GlmToggle,
                ReasoningEffort::High
            ),
            ReasoningEffort::High
        );
    }

    fn style_for(base_url: &str, model: &str) -> ThinkingStyle {
        resolve_thinking_style(None, base_url, model, ApiMode::ChatCompletions)
    }

    #[test]
    fn explicit_pin_beats_detection() {
        // An operator who knows better pins the style; detection never
        // overrides the pin — including the `none` pin that suppresses
        // emission on a recognized host.
        assert_eq!(
            resolve_thinking_style(
                Some(ThinkingStyle::None),
                "https://api.deepseek.com/v1",
                "deepseek-chat",
                ApiMode::ChatCompletions
            ),
            ThinkingStyle::None
        );
        assert_eq!(
            resolve_thinking_style(
                Some(ThinkingStyle::Effort),
                "https://api.z.ai/api/paas/v4",
                "glm-4.6",
                ApiMode::ChatCompletions
            ),
            ThinkingStyle::Effort
        );
    }

    #[test]
    fn host_detection_matches_each_family() {
        assert_eq!(
            style_for("https://api.z.ai/api/paas/v4", "glm-4.6"),
            ThinkingStyle::GlmToggle
        );
        assert_eq!(
            style_for("https://open.bigmodel.cn/api/paas/v4", "glm-4.6"),
            ThinkingStyle::GlmToggle
        );
        assert_eq!(
            style_for("https://api.z.ai/api/paas/v4", "glm-5.3"),
            ThinkingStyle::GlmEffort
        );
        assert_eq!(
            style_for("https://open.bigmodel.cn/api/paas/v4", "glm-5.3-flash"),
            ThinkingStyle::GlmEffort
        );
        assert_eq!(
            style_for(
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "qwen3-max"
            ),
            ThinkingStyle::QwenToggle
        );
        assert_eq!(
            style_for(
                "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
                "qwen3-max"
            ),
            ThinkingStyle::QwenToggle
        );
        assert_eq!(
            style_for("https://api.deepseek.com/v1", "deepseek-chat"),
            ThinkingStyle::DeepseekThinking
        );
        assert_eq!(
            style_for("https://openrouter.ai/api/v1", "anthropic/claude-x"),
            ThinkingStyle::OpenrouterEffort
        );
    }

    #[test]
    fn host_suffix_match_rejects_lookalike_hosts() {
        // A host that merely contains the needle must not match.
        assert_eq!(
            style_for("https://pizz.ai.example.com/v1", "m"),
            ThinkingStyle::None
        );
        assert_eq!(
            style_for("https://deepseek.com.evil.io/v1", "m"),
            ThinkingStyle::None
        );
    }

    #[test]
    fn model_prefix_detection_covers_each_family() {
        assert_eq!(
            style_for("http://localhost:1234/v1", "glm-4.6"),
            ThinkingStyle::GlmToggle
        );
        assert_eq!(
            style_for("http://localhost:1234/v1", "glm-5.3-flash"),
            ThinkingStyle::GlmEffort
        );
        assert_eq!(
            style_for("http://localhost:1234/v1", "qwen3-8b"),
            ThinkingStyle::QwenToggle
        );
        assert_eq!(
            style_for("http://localhost:1234/v1", "deepseek-chat"),
            ThinkingStyle::DeepseekModel
        );
        assert_eq!(
            style_for("https://api.openai.com/v1", "gpt-5.2"),
            ThinkingStyle::Effort
        );
        assert_eq!(
            style_for("https://api.openai.com/v1", "o4-mini"),
            ThinkingStyle::Effort
        );
    }

    #[test]
    fn reseller_named_deepseek_models_do_not_get_the_sibling_swap() {
        // A third party's own DeepSeek naming has no `deepseek-reasoner` behind
        // It: swapping the model there is a hard provider error (a
        // Go-era profile configured `deepseek-v4.1-flash` with reasoning
        // = high asked for `deepseek-reasoner` and got
        // `401 Model deepseek-reasoner is not supported`). On the Go gateway
        // these resolve to the endpoint's own effort surface; on any other
        // unrecognized host they resolve to none — never the model-pair swap.
        for model in [
            "deepseek-v4.1-flash",
            "deepseek-v4-pro",
            "deepseek/deepseek-v4-flash-0731",
            "deepseek-r1",
        ] {
            assert_eq!(
                style_for("https://opencode.ai/zen/go/v1", model),
                ThinkingStyle::Effort,
                "{model} on the Go gateway resolves to the effort surface"
            );
            assert!(
                emission_for(
                    style_for("https://opencode.ai/zen/go/v1", model),
                    Some(ReasoningEffort::High),
                    model
                )
                .model_override
                .is_none(),
                "{model} must keep its configured name in the request body"
            );
            assert_eq!(
                style_for("http://localhost:1234/v1", model),
                ThinkingStyle::None,
                "{model} on an unrecognized host must resolve to none"
            );
        }
        // The canonical aliases keep the pair on non-vendor hosts; the vendor
        // host speaks the current `thinking` object dialect instead, and the
        // Go gateway — whose catalog carries no sibling alias — takes the
        // effort surface over the swap.
        assert_eq!(
            style_for("http://localhost:1234/v1", "deepseek-reasoner"),
            ThinkingStyle::DeepseekModel
        );
        assert_eq!(
            style_for("https://api.deepseek.com/v1", "deepseek-v4.1-flash"),
            ThinkingStyle::DeepseekThinking
        );
        assert_eq!(
            style_for("https://opencode.ai/zen/go/v1", "deepseek-reasoner"),
            ThinkingStyle::Effort
        );
    }

    #[test]
    fn opencode_go_gateway_resolves_to_effort_for_every_model() {
        // The Go gateway exposes one uniform reasoning_effort surface across
        // its whole catalog — probed per family — so endpoint detection
        // outranks the model-prefix arms there (the GLM toggle and the
        // DeepSeek sibling swap are vendor dialects the gateway does not
        // speak).
        for model in [
            "mimo-v2.6-pro",
            "mimo-v2.6-flash",
            "kimi-k3",
            "kimi-k2.7-code",
            "minimax-m3",
            "grok-4.7",
            "qwen3.8-flash",
            "glm-5.3-flash",
            "deepseek-flash",
            "gpt-5.6-luna",
            "hy4-preview",
            "longcat-2.0",
            "muse-spark-1.3-contributor",
            "omen-alpha",
        ] {
            assert_eq!(
                style_for("https://opencode.ai/zen/go/v1", model),
                ThinkingStyle::Effort,
                "{model} on the Go gateway must resolve to the effort style"
            );
        }
        // Path-scoped: the sibling Zen paths on the same host keep the
        // model-prefix detection, and the explicit pin still wins on the Go
        // gateway itself.
        assert_eq!(
            style_for("https://opencode.ai/zen/v1", "glm-5.3-flash"),
            ThinkingStyle::GlmEffort
        );
        assert_eq!(
            style_for("https://opencode.ai/zen/v1", "deepseek-v4.1-flash"),
            ThinkingStyle::None
        );
        assert_eq!(
            resolve_thinking_style(
                Some(ThinkingStyle::GlmToggle),
                "https://opencode.ai/zen/go/v1",
                "glm-5.3-flash",
                ApiMode::ChatCompletions
            ),
            ThinkingStyle::GlmToggle
        );
        // A host that merely contains the needle or the path must not match.
        assert_eq!(
            style_for("https://opencode.ai.example.com/zen/go/v1", "mimo-v2.6-pro"),
            ThinkingStyle::None
        );
    }

    #[test]
    fn numeric_effort_is_never_auto_detected() {
        // No host or model resolves to the numeric dialect — it exists only as
        // an operator pin for an endpoint they know accepts a numeric scale.
        for (base_url, model) in [
            ("https://api.openai.com/v1", "gpt-5.2"),
            ("https://api.deepseek.com/v1", "deepseek-chat"),
            ("https://api.z.ai/api/paas/v4", "glm-4.6"),
            ("http://localhost:1234/v1", "llama-3.3-70b"),
            ("https://opencode.ai/zen/go/v1", "deepseek-v4.1-flash"),
        ] {
            assert_ne!(
                style_for(base_url, model),
                ThinkingStyle::NumericEffort,
                "{model} on {base_url} must never auto-resolve to numeric_effort"
            );
        }
        assert_eq!(
            resolve_thinking_style(
                Some(ThinkingStyle::NumericEffort),
                "http://localhost:1234/v1",
                "deepseek-v4.1-flash",
                ApiMode::ChatCompletions
            ),
            ThinkingStyle::NumericEffort
        );
    }

    #[test]
    fn unknown_servers_resolve_to_none() {
        assert_eq!(
            style_for("http://localhost:1234/v1", "llama-3.3-70b"),
            ThinkingStyle::None
        );
        assert_eq!(
            style_for("https://llm.example.net/v1", "some-model"),
            ThinkingStyle::None
        );
    }

    #[test]
    fn glm_5_3_family_splits_from_the_toggle_everywhere_detection_reaches() {
        // Pre-5.3 GLMs keep the enabled/disabled toggle on the vendor hosts,
        // on unrecognized hosts (model prefix), and under a reseller alias;
        // 5.3-family models take the always-on effort surface everywhere
        // except where a stronger arm wins (the Go gateway's uniform effort
        // surface, an explicit pin).
        for model in ["glm-4.6", "glm-4.7", "glm-5.2", "glm-5.1-highspeed"] {
            assert_eq!(
                style_for("https://api.z.ai/api/paas/v4", model),
                ThinkingStyle::GlmToggle,
                "{model} on z.ai keeps the toggle"
            );
        }
        for model in ["glm-5.3", "glm-5.3-flash", "GLM-5.3-Flash"] {
            assert_eq!(
                style_for("https://api.z.ai/api/paas/v4", model),
                ThinkingStyle::GlmEffort,
                "{model} on z.ai takes the effort surface"
            );
            assert_eq!(
                style_for("http://localhost:1234/v1", model),
                ThinkingStyle::GlmEffort,
                "{model} on an unrecognized host takes the effort surface by prefix"
            );
        }
        assert_eq!(
            style_for("https://opencode.ai/zen/go/v1", "glm-5.3-flash"),
            ThinkingStyle::Effort,
            "the Go gateway's uniform surface outranks the vendor dialect"
        );
        assert_eq!(
            resolve_thinking_style(
                Some(ThinkingStyle::GlmToggle),
                "https://api.z.ai/api/paas/v4",
                "glm-5.3",
                ApiMode::ChatCompletions
            ),
            ThinkingStyle::GlmToggle,
            "an operator pin still beats the 5.3 detection"
        );
    }

    #[test]
    fn control_levels_pin_the_wire_surface_per_style() {
        // The per-profile level list the desktop renders: exactly what each
        // wire accepts — GLM-5.3 has no off (disabling is unsupported),
        // DeepSeek's vendor tiers have no minimal/medium, OpenRouter forwards
        // the full ladder, and the clamp-or-fold surfaces never offer a max
        // tier their wire can't carry.
        assert_eq!(
            control_levels(ThinkingStyle::GlmEffort),
            &["low", "high", "max"]
        );
        assert_eq!(
            control_levels(ThinkingStyle::DeepseekThinking),
            &["off", "low", "high", "max"]
        );
        assert_eq!(
            control_levels(ThinkingStyle::OpenrouterEffort),
            &["off", "minimal", "low", "medium", "high", "max"]
        );
        for style in [
            ThinkingStyle::Effort,
            ThinkingStyle::ResponsesEffort,
            ThinkingStyle::NumericEffort,
            ThinkingStyle::MessagesBudget,
        ] {
            assert_eq!(
                control_levels(style),
                &["off", "minimal", "low", "medium", "high"],
                "{style:?} has no wire max tier"
            );
        }
        for style in [
            ThinkingStyle::GlmToggle,
            ThinkingStyle::QwenToggle,
            ThinkingStyle::DeepseekModel,
            ThinkingStyle::None,
        ] {
            assert!(
                control_levels(style).is_empty(),
                "{style:?} is not effort-shaped and offers no level list"
            );
        }
    }

    #[test]
    fn control_default_names_the_vendor_level_per_style() {
        // The level an endpoint runs on its own when nothing is pinned: a
        // surface shows this rather than "whatever the model decides".
        assert_eq!(
            control_default(ThinkingStyle::GlmEffort, "glm-5.3"),
            Some(ReasoningEffort::Max)
        );
        assert_eq!(
            control_default(ThinkingStyle::DeepseekThinking, "deepseek-v4.1-flash"),
            Some(ReasoningEffort::High)
        );
        // Extended thinking is opt-in on the Messages wire — absence is Off.
        assert_eq!(
            control_default(ThinkingStyle::MessagesBudget, "claude-x"),
            Some(ReasoningEffort::Off)
        );
        // Toggles default to thinking ON (any non-off level renders as On).
        for style in [ThinkingStyle::GlmToggle, ThinkingStyle::QwenToggle] {
            assert_eq!(
                control_default(style, "any-model"),
                Some(ReasoningEffort::Medium),
                "{style:?} enables thinking server-side by default"
            );
        }
        // The sibling pair's control IS the model name: absence keeps the side
        // the profile already points at.
        assert_eq!(
            control_default(ThinkingStyle::DeepseekModel, DEEPSEEK_REASONER_MODEL),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(
            control_default(ThinkingStyle::DeepseekModel, DEEPSEEK_CHAT_MODEL),
            Some(ReasoningEffort::Off)
        );
    }

    #[test]
    fn control_default_is_unknown_where_no_vendor_documents_one() {
        // Per-model defaults the harness cannot see: a level claimed here
        // would be a guess, so the surface names the actor instead.
        for style in [
            ThinkingStyle::Effort,
            ThinkingStyle::OpenrouterEffort,
            ThinkingStyle::NumericEffort,
            ThinkingStyle::None,
        ] {
            assert_eq!(
                control_default(style, "gpt-5.6-luna"),
                None,
                "{style:?} has no harness-knowable default"
            );
        }
    }

    #[test]
    fn control_default_lands_on_a_level_the_style_offers() {
        // Every default a control surface can name must be a row that style's
        // picker can display, or the chip would claim a level it cannot show.
        for style in [
            ThinkingStyle::GlmEffort,
            ThinkingStyle::DeepseekThinking,
            ThinkingStyle::Effort,
            ThinkingStyle::OpenrouterEffort,
            ThinkingStyle::NumericEffort,
            ThinkingStyle::MessagesBudget,
        ] {
            let Some(default) = control_default(style, "any-model") else {
                continue;
            };
            let levels = control_levels(style);
            assert!(
                levels.contains(&default.as_str()),
                "{style:?} defaults to {}, which is not in {levels:?}",
                default.as_str()
            );
        }
    }

    #[test]
    fn messages_mode_resolves_to_budget_style_when_unpinned() {
        assert_eq!(
            resolve_thinking_style(
                None,
                "https://api.anthropic.com",
                "claude-x",
                ApiMode::Messages
            ),
            ThinkingStyle::MessagesBudget
        );
        // The pin still wins on the messages wire.
        assert_eq!(
            resolve_thinking_style(
                Some(ThinkingStyle::None),
                "https://api.anthropic.com",
                "claude-x",
                ApiMode::Messages
            ),
            ThinkingStyle::None
        );
    }

    #[test]
    fn control_shape_groups_the_styles() {
        assert_eq!(
            control_shape(ThinkingStyle::None),
            ThinkingControlShape::None
        );
        assert_eq!(
            control_shape(ThinkingStyle::GlmToggle),
            ThinkingControlShape::Toggle
        );
        assert_eq!(
            control_shape(ThinkingStyle::GlmEffort),
            ThinkingControlShape::Effort
        );
        assert_eq!(
            control_shape(ThinkingStyle::QwenToggle),
            ThinkingControlShape::Toggle
        );
        assert_eq!(
            control_shape(ThinkingStyle::DeepseekModel),
            ThinkingControlShape::ModelPair
        );
        assert_eq!(
            control_shape(ThinkingStyle::DeepseekThinking),
            ThinkingControlShape::Effort
        );
        assert_eq!(
            control_shape(ThinkingStyle::NumericEffort),
            ThinkingControlShape::Effort
        );
        assert_eq!(
            control_shape(ThinkingStyle::Effort),
            ThinkingControlShape::Effort
        );
        assert_eq!(
            control_shape(ThinkingStyle::OpenrouterEffort),
            ThinkingControlShape::Effort
        );
        assert_eq!(
            control_shape(ThinkingStyle::MessagesBudget),
            ThinkingControlShape::Effort
        );
    }

    #[test]
    fn emission_per_style_and_level() {
        let high = Some(ReasoningEffort::High);
        let off = Some(ReasoningEffort::Off);

        // GLM: toggle payload, level collapses to enabled.
        assert_eq!(
            emission_for(ThinkingStyle::GlmToggle, high, "glm-4.6").fields,
            vec![("thinking".to_string(), json!({"type": "enabled"}))]
        );
        assert_eq!(
            emission_for(
                ThinkingStyle::GlmToggle,
                Some(ReasoningEffort::Low),
                "glm-4.6"
            )
            .fields,
            vec![("thinking".to_string(), json!({"type": "enabled"}))]
        );
        assert_eq!(
            emission_for(ThinkingStyle::GlmToggle, off, "glm-4.6").fields,
            vec![("thinking".to_string(), json!({"type": "disabled"}))]
        );

        // GLM-5.3: the always-on effort surface — `thinking: enabled` plus a
        // top-level `reasoning_effort` in the vendor's low/high/max set; Off
        // is the vendor's documented disabled-migration (enabled + low), not
        // a `disabled` payload the API hard-rejects.
        assert_eq!(
            emission_for(
                ThinkingStyle::GlmEffort,
                Some(ReasoningEffort::Max),
                "glm-5.3"
            )
            .fields,
            vec![
                ("thinking".to_string(), json!({"type": "enabled"})),
                ("reasoning_effort".to_string(), json!("max"))
            ]
        );
        assert_eq!(
            emission_for(ThinkingStyle::GlmEffort, off, "glm-5.3").fields,
            vec![
                ("thinking".to_string(), json!({"type": "enabled"})),
                ("reasoning_effort".to_string(), json!("low"))
            ]
        );
        // Levels the surface lacks fold onto their neighbors.
        assert_eq!(
            emission_for(
                ThinkingStyle::GlmEffort,
                Some(ReasoningEffort::Minimal),
                "glm-5.3"
            )
            .fields,
            vec![
                ("thinking".to_string(), json!({"type": "enabled"})),
                ("reasoning_effort".to_string(), json!("low"))
            ]
        );
        assert_eq!(
            emission_for(
                ThinkingStyle::GlmEffort,
                Some(ReasoningEffort::Medium),
                "glm-5.3"
            )
            .fields,
            vec![
                ("thinking".to_string(), json!({"type": "enabled"})),
                ("reasoning_effort".to_string(), json!("high"))
            ]
        );

        // Qwen: boolean toggle.
        assert_eq!(
            emission_for(ThinkingStyle::QwenToggle, high, "qwen3-max").fields,
            vec![("enable_thinking".to_string(), json!(true))]
        );
        assert_eq!(
            emission_for(ThinkingStyle::QwenToggle, off, "qwen3-max").fields,
            vec![("enable_thinking".to_string(), json!(false))]
        );

        // Effort: the level string; off is absence; max clamps to the
        // surface's ceiling (the OpenAI-style wire has no max tier).
        assert_eq!(
            emission_for(ThinkingStyle::Effort, high, "gpt-5.2").fields,
            vec![("reasoning_effort".to_string(), json!("high"))]
        );
        assert_eq!(
            emission_for(ThinkingStyle::Effort, Some(ReasoningEffort::Max), "gpt-5.2").fields,
            vec![("reasoning_effort".to_string(), json!("high"))]
        );
        assert!(emission_for(ThinkingStyle::Effort, off, "gpt-5.2").is_empty());

        // Responses API: the nested reasoning object; off is absence; max
        // clamps to the surface's ceiling.
        assert_eq!(
            emission_for(ThinkingStyle::ResponsesEffort, high, "gpt-6.1-sol").fields,
            vec![("reasoning".to_string(), json!({"effort": "high"}))]
        );
        assert_eq!(
            emission_for(
                ThinkingStyle::ResponsesEffort,
                Some(ReasoningEffort::Max),
                "gpt-6.1-sol"
            )
            .fields,
            vec![("reasoning".to_string(), json!({"effort": "high"}))]
        );
        assert!(emission_for(ThinkingStyle::ResponsesEffort, off, "gpt-6.1-sol").is_empty());

        // DeepSeek's thinking object: levels fold onto low/high, max is the
        // vendor's own top tier, off disables.
        assert_eq!(
            emission_for(ThinkingStyle::DeepseekThinking, high, "deepseek-chat").fields,
            vec![(
                "thinking".to_string(),
                json!({"type": "enabled", "reasoning_effort": "high"})
            )]
        );
        assert_eq!(
            emission_for(
                ThinkingStyle::DeepseekThinking,
                Some(ReasoningEffort::Minimal),
                "m"
            )
            .fields,
            vec![(
                "thinking".to_string(),
                json!({"type": "enabled", "reasoning_effort": "low"})
            )]
        );
        assert_eq!(
            emission_for(
                ThinkingStyle::DeepseekThinking,
                Some(ReasoningEffort::Medium),
                "m"
            )
            .fields,
            vec![(
                "thinking".to_string(),
                json!({"type": "enabled", "reasoning_effort": "high"})
            )]
        );
        assert_eq!(
            emission_for(
                ThinkingStyle::DeepseekThinking,
                Some(ReasoningEffort::Max),
                "m"
            )
            .fields,
            vec![(
                "thinking".to_string(),
                json!({"type": "enabled", "reasoning_effort": "max"})
            )]
        );
        assert_eq!(
            emission_for(ThinkingStyle::DeepseekThinking, off, "deepseek-chat").fields,
            vec![("thinking".to_string(), json!({"type": "disabled"}))]
        );

        // Numeric: every level emits, off included (0 is the off state); max
        // tops the same 0-100 scale as high.
        for (effort, value) in [
            (ReasoningEffort::Off, 0),
            (ReasoningEffort::Minimal, 25),
            (ReasoningEffort::Low, 50),
            (ReasoningEffort::Medium, 75),
            (ReasoningEffort::High, 100),
            (ReasoningEffort::Max, 100),
        ] {
            assert_eq!(
                emission_for(ThinkingStyle::NumericEffort, Some(effort), "any").fields,
                vec![("reasoning_effort".to_string(), json!(value))],
                "numeric effort for {effort:?}"
            );
        }

        // OpenRouter: nested effort object; the vendor max tier forwards
        // verbatim (probed live: 200 with reasoning tokens billed).
        assert_eq!(
            emission_for(
                ThinkingStyle::OpenrouterEffort,
                Some(ReasoningEffort::Medium),
                "m"
            )
            .fields,
            vec![("reasoning".to_string(), json!({"effort": "medium"}))]
        );
        assert_eq!(
            emission_for(
                ThinkingStyle::OpenrouterEffort,
                Some(ReasoningEffort::Max),
                "m"
            )
            .fields,
            vec![("reasoning".to_string(), json!({"effort": "max"}))]
        );
        // OpenRouter off: `enabled: false` — the one effort-shaped dialect
        // with a real off key. Absence here falls through to the endpoint
        // default, which for reasoning-default-on models keeps thinking on.
        assert_eq!(
            emission_for(ThinkingStyle::OpenrouterEffort, off, "m").fields,
            vec![("reasoning".to_string(), json!({"enabled": false}))]
        );

        // DeepSeek: sibling model swap; off → chat model.
        assert_eq!(
            emission_for(ThinkingStyle::DeepseekModel, high, "deepseek-chat").model_override,
            Some(DEEPSEEK_REASONER_MODEL.to_string())
        );
        assert_eq!(
            emission_for(ThinkingStyle::DeepseekModel, off, "deepseek-reasoner").model_override,
            Some(DEEPSEEK_CHAT_MODEL.to_string())
        );
        // A model already on the target sibling needs no override — the fast
        // path stays byte-identical.
        assert!(emission_for(ThinkingStyle::DeepseekModel, off, DEEPSEEK_CHAT_MODEL).is_empty());
    }

    #[test]
    fn emission_absent_level_is_empty_for_every_style() {
        for style in [
            ThinkingStyle::None,
            ThinkingStyle::GlmToggle,
            ThinkingStyle::GlmEffort,
            ThinkingStyle::QwenToggle,
            ThinkingStyle::DeepseekThinking,
            ThinkingStyle::DeepseekModel,
            ThinkingStyle::OpenrouterEffort,
            ThinkingStyle::Effort,
            ThinkingStyle::ResponsesEffort,
            ThinkingStyle::NumericEffort,
            ThinkingStyle::MessagesBudget,
        ] {
            assert!(
                emission_for(style, None, "any-model").is_empty(),
                "unset level must emit nothing for style {style:?}"
            );
        }
    }

    #[test]
    fn responses_wire_resolves_its_own_dialect() {
        // The mode is the wire statement: every unpinned api_mode=responses
        // profile speaks the nested reasoning object — the ChatGPT-plan
        // connection's `gpt-6*` family included, which model-prefix
        // detection does not know.
        assert_eq!(
            resolve_thinking_style(
                None,
                "https://api.openai.com/v1",
                "gpt-6.1-sol",
                ApiMode::Responses,
            ),
            ThinkingStyle::ResponsesEffort
        );
        // An explicit pin still outranks the wire.
        assert_eq!(
            resolve_thinking_style(
                Some(ThinkingStyle::None),
                "https://api.openai.com/v1",
                "gpt-6.1-sol",
                ApiMode::Responses,
            ),
            ThinkingStyle::None
        );
        // The chat-completions wire keeps prefix detection: an unknown
        // family stays unrecognized there — no keys ship to a server that
        // may reject them.
        assert_eq!(
            resolve_thinking_style(
                None,
                "https://api.openai.com/v1",
                "gpt-6.1-sol",
                ApiMode::ChatCompletions,
            ),
            ThinkingStyle::None
        );
    }

    #[test]
    fn emission_none_style_is_empty_even_with_a_level() {
        assert!(emission_for(ThinkingStyle::None, Some(ReasoningEffort::High), "m").is_empty());
    }

    #[test]
    fn messages_budget_shapes() {
        let high = Some(ReasoningEffort::High);
        let emission = emission_for(ThinkingStyle::MessagesBudget, high, "claude-x");
        assert_eq!(
            emission.fields,
            vec![(
                "thinking".to_string(),
                json!({"type": "enabled", "budget_tokens": 24576})
            )]
        );
        assert!(
            emission.omit_temperature,
            "extended thinking requires temperature to be absent"
        );
        assert_eq!(messages_min_max_tokens(ReasoningEffort::High), 24576 + 4096);
        assert_eq!(
            messages_min_max_tokens(ReasoningEffort::Minimal),
            1024 + 4096
        );
        assert!(emission_for(
            ThinkingStyle::MessagesBudget,
            Some(ReasoningEffort::Off),
            "c"
        )
        .is_empty());
    }

    #[test]
    fn host_of_strips_scheme_path_port_and_userinfo() {
        assert_eq!(host_of("https://api.z.ai/api/paas/v4"), "api.z.ai");
        assert_eq!(host_of("http://localhost:1234/v1"), "localhost");
        assert_eq!(
            host_of("https://user:pass@api.deepseek.com/v1"),
            "api.deepseek.com"
        );
        assert_eq!(host_of("deepseek.com"), "deepseek.com");
    }

    #[test]
    fn thinking_style_strings_round_trip() {
        for style in [
            ThinkingStyle::GlmToggle,
            ThinkingStyle::GlmEffort,
            ThinkingStyle::QwenToggle,
            ThinkingStyle::DeepseekThinking,
            ThinkingStyle::DeepseekModel,
            ThinkingStyle::OpenrouterEffort,
            ThinkingStyle::Effort,
            ThinkingStyle::ResponsesEffort,
            ThinkingStyle::NumericEffort,
            ThinkingStyle::MessagesBudget,
            ThinkingStyle::None,
        ] {
            assert_eq!(ThinkingStyle::parse(style.as_str()), Some(style));
        }
        assert_eq!(ThinkingStyle::parse("bogus"), None);
    }
}
