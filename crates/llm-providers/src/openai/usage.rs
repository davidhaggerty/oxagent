//! Usage accounting parsers for the provider families OpenAI
//! (chat + responses) and the Messages wire, plus the tool-call argument
//! value normalizer shared by the wire paths.

use super::*;

pub(crate) fn parse_arguments_value(value: Option<&Value>) -> Result<Value> {
    match value {
        Some(Value::String(raw)) => serde_json::from_str(raw)
            .map_err(|e| Error::Llm(format!("Failed to parse tool arguments: {}", e))),
        Some(value) => Ok(value.clone()),
        None => Ok(Value::Object(Default::default())),
    }
}

pub(crate) fn optional_usage_field(usage: &Value, names: &[&str]) -> Option<u64> {
    names
        .iter()
        .find_map(|name| usage.get(*name).and_then(Value::as_u64))
}

/// Read a value from a dot-separated path into a JSON object, e.g.
/// `output_tokens_details.reasoning_tokens`. Returns `None` if any step is
/// missing or not an object.
pub(crate) fn nested_u64(usage: &Value, path: &str) -> Option<u64> {
    let mut current = usage;
    for segment in path.split('.') {
        current = current.get(segment)?;
    }
    current.as_u64()
}

pub(crate) fn parse_responses_usage(usage: &Value) -> TokenUsage {
    let prompt_value = optional_usage_field(usage, &["input_tokens", "prompt_tokens"]);
    let completion_value = optional_usage_field(usage, &["output_tokens", "completion_tokens"]);
    let prompt_tokens = prompt_value.unwrap_or_default() as usize;
    let completion_tokens = completion_value.unwrap_or_default() as usize;
    // Reasoning tokens are exposed under several OpenAI-compatible shapes.
    // DeepSeek/OpenRouter commonly use `completion_tokens_details`, while
    // Responses uses `output_tokens_details`; a few gateways flatten the
    // field. All are explicit provider counts. Never estimate this value from
    // reasoning text or from completion_tokens.
    let reasoning_tokens = [
        "output_tokens_details.reasoning_tokens",
        "completion_tokens_details.reasoning_tokens",
    ]
    .iter()
    .find_map(|path| nested_u64(usage, path))
    .or_else(|| usage.get("reasoning_tokens").and_then(Value::as_u64));
    // Automatic prefix-cache breakdown, in the shapes the user's providers
    // actually emit: OpenAI/OpenRouter/GLM/Cline nest under
    // `prompt_tokens_details.cached_tokens`; DeepSeek's native API uses the
    // flat `prompt_cache_hit_tokens`/`prompt_cache_miss_tokens`; OpenRouter
    // additionally reports `cache_write_tokens`. The Messages wire's fields are
    // handled in `parse_messages_usage`. `None` = provider reported no cache
    // breakdown, never estimated. Miss is sourced from the provider's own
    // miss count when there is one and derived as `prompt − cached`
    // otherwise; `prompt_tokens` is already inclusive of cache-served tokens
    // on this wire, so hit rate and miss math need no normalization.
    let cached_input_tokens = nested_u64(usage, "prompt_tokens_details.cached_tokens")
        // The Responses wire nests the same breakdown under
        // `input_tokens_details` instead.
        .or_else(|| nested_u64(usage, "input_tokens_details.cached_tokens"))
        .or_else(|| usage.get("prompt_cache_hit_tokens").and_then(Value::as_u64));
    let cache_miss_tokens = usage
        .get("prompt_cache_miss_tokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            cached_input_tokens.map(|cached| (prompt_tokens as u64).saturating_sub(cached))
        });
    // A genuine cache write only — OpenRouter's `cache_write_tokens`.
    // DeepSeek's flat miss count is NOT a write: misses are full-price input,
    // not premium-billed cache creations — folding the miss count in here
    // would render the write column economically meaningless.
    let cache_write_tokens = usage
        .get("cache_write_tokens")
        .and_then(Value::as_u64)
        .or_else(|| nested_u64(usage, "input_tokens_details.cache_write_tokens"));
    let reported_total_tokens = optional_usage_field(usage, &["total_tokens"]);
    let component_total = prompt_tokens.saturating_add(completion_tokens);
    let has_complete_components = prompt_value.is_some() && completion_value.is_some();
    TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens: reported_total_tokens
            .map(|value| value as usize)
            .or_else(|| has_complete_components.then_some(component_total))
            .unwrap_or_default(),
        reasoning_tokens,
        total_tokens_source: if reported_total_tokens.is_some() {
            TokenCountSource::ProviderReported
        } else if has_complete_components {
            TokenCountSource::ProviderComponents
        } else {
            TokenCountSource::Unknown
        },
        cached_input_tokens,
        cache_write_tokens,
        cache_miss_tokens,
        raw_usage: Some(usage.clone()),
        provider_attempts: None,
    }
}

/// Parse the usage object from a Chat Completions stream's terminal chunk.
/// Shape: top-level `prompt_tokens` / `completion_tokens` / `total_tokens`,
/// with optional `reasoning_tokens`. Reuses the Responses parser since it
/// accepts the same field names; the only extra work is the reasoning-token
/// fallback, which the Responses parser already handles.
pub(crate) fn parse_chat_usage(usage: &Value) -> TokenUsage {
    parse_responses_usage(usage)
}

pub(crate) fn parse_messages_usage(usage: &Value) -> TokenUsage {
    let prompt_value = optional_usage_field(usage, &["input_tokens"]);
    let completion_value = optional_usage_field(usage, &["output_tokens"]);
    // Messages-family providers report `input_tokens` EXCLUDING the cache
    // fields; the reads and writes come back separately. Normalize
    // `prompt_tokens` to everything the provider actually processed
    // (input + read + creation) so downstream `cached ÷ prompt` hit rates,
    // miss math, and persisted run totals are correct on this wire too —
    // computing them off raw `input_tokens` could exceed 100% and
    // under-counted what the provider billed for.
    let cached_input_tokens = usage.get("cache_read_input_tokens").and_then(Value::as_u64);
    let cache_write_tokens = usage
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64);
    let prompt_tokens = prompt_value
        .unwrap_or_default()
        .saturating_add(cached_input_tokens.unwrap_or(0))
        .saturating_add(cache_write_tokens.unwrap_or(0)) as usize;
    let completion_tokens = completion_value.unwrap_or_default() as usize;
    let has_complete_components = prompt_value.is_some() && completion_value.is_some();
    // The Messages wire's explicit cache breakpoints report reads
    // (`cache_read_input_tokens`) and writes (`cache_creation_input_tokens`).
    // The uncached remainder IS the miss — full-price input — reported
    // directly as `input_tokens`. When no cache field is present at all the
    // provider reported no breakdown, so miss stays `None`.
    let breakdown_reported = cached_input_tokens.is_some() || cache_write_tokens.is_some();
    let cache_miss_tokens = breakdown_reported.then(|| {
        prompt_value.unwrap_or(
            (prompt_tokens as u64)
                .saturating_sub(cached_input_tokens.unwrap_or(0) + cache_write_tokens.unwrap_or(0)),
        )
    });
    TokenUsage {
        prompt_tokens,
        completion_tokens,
        total_tokens: prompt_tokens.saturating_add(completion_tokens),
        reasoning_tokens: None,
        total_tokens_source: if has_complete_components {
            TokenCountSource::ProviderComponents
        } else {
            TokenCountSource::Unknown
        },
        cached_input_tokens,
        cache_write_tokens,
        cache_miss_tokens,
        raw_usage: Some(usage.clone()),
        provider_attempts: None,
    }
}
