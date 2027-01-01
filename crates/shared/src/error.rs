use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Main error type for OxAgent
#[derive(Error, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "detail")]
pub enum Error {
    #[error("Configuration error: {0}")]
    Config(String),

    #[error("IO error: {0}")]
    Io(String),

    #[error("LLM error: {0}")]
    Llm(String),

    #[error("Stream aborted by the runaway-output guard: {emitted_bytes} bytes exceeds the {cap_bytes}-byte per-call budget")]
    StreamOutputLimit {
        emitted_bytes: usize,
        cap_bytes: usize,
    },

    #[error("Agent error: {0}")]
    Agent(String),

    #[error("Tool error: {0}")]
    Tool(String),

    #[error("Gateway error: {0}")]
    Gateway(String),

    #[error("Channel error: {0}")]
    Channel(String),

    #[error("Memory error: {0}")]
    Memory(String),

    #[error("Serialization error: {0}")]
    Serialization(String),

    #[error("Authentication error: {0}")]
    Auth(String),

    #[error("Secret store error: {0}")]
    Secret(String),

    #[error("Timeout error: {0}")]
    Timeout(String),

    #[error("Benchmark error: {0}")]
    Benchmark(String),

    #[error("Unimplemented: {0}")]
    Unimplemented(String),
}

impl Error {
    pub fn is_timeout(&self) -> bool {
        matches!(self, Error::Timeout(_))
    }

    pub fn is_auth(&self) -> bool {
        matches!(self, Error::Auth(_))
    }

    /// True when the provider returned a tool call whose `arguments` string
    /// failed to parse as JSON. Weak-tool-adherence models (notably DeepSeek
    /// via OpenRouter) emit malformed JSON when a tool argument embeds a large
    /// payload (e.g. a multi-KB file written via `workspace_patch`). The runner
    /// treats this as recoverable — re-prompting the model to retry the call
    /// with properly escaped JSON — rather than letting it abort the whole run.
    pub fn is_tool_argument_parse_error(&self) -> bool {
        matches!(self, Error::Llm(msg) if msg.contains("Failed to parse tool arguments"))
    }

    /// True when response bytes arrived but could not be decoded — the
    /// mid-drain transport class ("Stream read failed: error decoding
    /// response body") and its non-streaming sibling ("Failed to parse
    /// response"). The provider's retry ladder wraps only the stream open /
    /// single request, so this class has no ladder; the agent loop's bounded
    /// re-send is its only recovery. Status-bearing rejections are classified
    /// by their status instead — a 4xx/5xx body that fails to parse is a real
    /// rejection and must not be re-sent — but a 2xx response whose body
    /// fails to parse IS undecodable bytes: the provider accepted the request
    /// and returned garbage, so it earns the same bounded re-send as a
    /// mid-stream cut (gateway-audit P13).
    pub fn is_stream_decode_failure(&self) -> bool {
        matches!(self, Error::Llm(msg) if {
            !msg.contains("HTTP error: ")
                && !excluded_by_non_2xx_status_suffix(msg)
                && (msg.contains("Stream read failed")
                    || msg.contains("error decoding response body")
                    || msg.contains("Failed to parse response"))
        })
    }

    /// True when the provider rejected the request as exceeding the model's
    /// real context window — the `Error::Llm` half of
    /// [`is_context_overflow_text`], which owns the marker list. The runner's
    /// chars/4 estimate can be wrong, and the configured
    /// `context_window_tokens` can exceed the model's actual window, so this
    /// provider-reported signal is the authoritative trigger for
    /// overflow-recovery compaction.
    /// Marker the turn watchdog stamps on the error it raises when one model
    /// turn goes `[agent.loop] max_turn_seconds` without model output. Exported
    /// so the runner classifies the same string the watchdog writes.
    pub const TURN_WATCHDOG_MARKER: &'static str = "Turn watchdog fired";

    /// True when the turn watchdog aborted this attempt. Judged on
    /// the rendered text, not the variant: the fleet's failover ladder wraps
    /// the last attempt ("All configured providers failed; last failure from
    /// '…'"), and a wrapped watchdog turn is still a watchdog turn — a spent
    /// per-attempt budget, never a provider verdict.
    pub fn is_turn_watchdog(&self) -> bool {
        self.to_string().contains(Self::TURN_WATCHDOG_MARKER)
    }

    pub fn is_context_overflow(&self) -> bool {
        matches!(self, Error::Llm(msg) if is_context_overflow_text(msg))
    }

    /// True when the provider refused a request because of the *shape of a
    /// media part* rather than the model's capabilities: the body names
    /// `content.type` (Zhipu/GLM answers `{"code":"1210","message":"content.type
    /// is invalid"}` to an image on a text-only endpoint). The runner's
    /// text-only retry classifies on this, so a generic 400 that says nothing
    /// about content types still dies as an `LlmError` instead of being
    /// silently stripped of its media.
    pub fn is_media_content_refusal(&self) -> bool {
        matches!(self, Error::Llm(msg) if is_media_content_refusal_text(msg))
    }

    /// The endpoint's content schema rejected the `input_audio` part itself.
    /// This is narrower than a malformed clip: the variant is unknown, so
    /// only audio is dropped and images can stay for vision-capable models.
    pub fn is_audio_content_refusal(&self) -> bool {
        matches!(self, Error::Llm(msg) if is_audio_content_refusal_text(msg))
    }

    /// The provider refused the request on a **usage window** (quota), not a
    /// momentary rate limit: the body says the account's limit is reached and
    /// usually names a reset far enough out that the default breaker TTL is
    /// shorter than the wait. Deliberately narrower than "429" — a plain
    /// rate-limit burst is transient and stays with the standard breaker.
    /// Aggregator wrappers are the exception: a 429 whose body only says
    /// "Upstream request failed" hides the window refusal behind a
    /// `server_error` body — without the park, the 10-minute breaker alone
    /// re-probes the profile for the rest of a multi-hour window.
    pub fn is_quota_limit(&self) -> bool {
        matches!(self, Error::Llm(msg) if {
            let lower = msg.to_ascii_lowercase();
            lower.contains("usage limit")
                || lower.contains("usage_limit")
                || lower.contains("quota")
                // An exhausted prepaid balance is the same spent window with a
                // different body ("429 code 1113 Insufficient balance or no
                // resource package"); without it the profile re-enters the
                // window on every send.
                || lower.contains("insufficient balance")
                || lower.contains("no resource package")
                || (lower.contains("429") && lower.contains("upstream request failed"))
        })
    }

    /// The provider rejected the profile's **credential** — a stable refusal a
    /// resend cannot fix, as opposed to a transient rate-limit burst. Narrow on
    /// purpose: a bare 403 can be a request-policy refusal, so only the
    /// credential shapes park, and only under an auth status.
    pub fn is_parked_auth(&self) -> bool {
        matches!(self, Error::Llm(msg) if {
            let lower = msg.to_ascii_lowercase();
            lower.contains("no cookie auth credentials")
                || lower.contains("invalid api key")
                || lower.contains("invalid_api_key")
                || lower.contains("incorrect api key")
                || (lower.contains("401")
                    && (lower.contains("unauthorized") || lower.contains("authentication")))
        })
    }

    /// A `spawn_blocking` join that lost its task to cancellation — the
    /// shutdown race where the runtime tears down while a store call is in
    /// flight, not a store failure. Matched on the join prefix plus the
    /// cancellation phrasing so a genuine join failure (a poisoned or locked
    /// store) still classifies as an error.
    pub fn is_task_join_cancellation(&self) -> bool {
        matches!(self, Error::Memory(msg) if {
            msg.starts_with("Task join error:") && msg.contains("was cancelled")
        })
    }

    /// A short, stable category string for surfacing errors to the UI. The
    /// frontend maps these to human-readable messages ("Rate limited — retry in
    /// a moment", "Couldn't reach the model", …) so the user gets a useful hint
    /// instead of a raw provider error string.
    ///
    /// Rate-limit and timeout are detected by substring since the underlying
    /// HTTP error surfaces as an `Error::Llm("HTTP error: 429 …")` string
    /// rather than a typed variant.
    pub fn category(&self) -> &'static str {
        match self {
            Error::Auth(_) => "auth",
            Error::Timeout(_) => "timeout",
            Error::Io(_) => "network",
            Error::Llm(msg) => {
                let lower = msg.to_ascii_lowercase();
                if lower.contains("429")
                    || lower.contains("rate limit")
                    || lower.contains("rate_limit")
                {
                    "rate_limit"
                } else if lower.contains("401")
                    || lower.contains("unauthorized")
                    || lower.contains("invalid api key")
                {
                    "auth"
                } else if lower.contains("timeout") || lower.contains("timed out") {
                    "timeout"
                } else if lower.contains("connection")
                    || lower.contains("dns")
                    || lower.contains("connect")
                    || lower.contains("network")
                    // reqwest's mid-body decode failure Display — the string a
                    // dropped provider connection surfaces as. It is a network
                    // event, not a model rejection (e2e audit F1).
                    || lower.contains("error decoding response body")
                {
                    "network"
                } else if lower.contains("failed to parse tool arguments") {
                    "tool_argument"
                } else {
                    "model"
                }
            }
            _ => "unknown",
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The `"(status <code>, …)"` suffix the non-streaming parse failure carries
/// (`openai`'s `Failed to parse response: … (status {status}, …)`). Only a
/// real rejection (4xx/5xx) excludes the decode class: a 2xx whose body
/// failed to parse is undecodable bytes, not a rejection, so it stays
/// recoverable. An unparseable suffix keeps the conservative exclusion —
/// treat it as status-bearing rather than guess.
/// The ONE context-window-refusal marker list: true when provider body text
/// says the request exceeded the model's context limit. Two callers depend on
/// it — [`Error::is_context_overflow`] (the overflow-recovery trigger) and the
/// summarizer's size-determinism check in `agent::compaction`, which stops
/// re-sending a history an identical retry would fail on. They were two
/// hand-kept copies of the same markers, so a marker added to one and not the
/// other silently split the two verdicts.
///
/// Markers cover the OpenAI-style message ("This model's maximum context
/// length is …"), the `context_length_…` error codes, and the
/// other provider phrasings. A generic 400 body matches none of them, which
/// is what keeps a non-size failure from counting as one.
pub fn is_context_overflow_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("context length")
        || lower.contains("context_length")
        || lower.contains("maximum context")
        || lower.contains("max context")
        || lower.contains("too many tokens")
        || lower.contains("input is too long")
        || lower.contains("prompt is too long")
}

/// True when provider body text says this endpoint's content schema has no
/// `input_audio` variant. Deliberately narrower than "audio" errors: bad clip
/// data or format is a tool/input bug, not evidence the endpoint cannot hear.
pub fn is_audio_content_refusal_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    (lower.contains("unknown variant `input_audio`")
        || lower.contains("unknown variant \"input_audio\""))
        && lower.contains("expected one of")
}

/// True when provider body text says a *content part's type* is wrong for this
/// endpoint — the Zhipu/GLM `1210` shape (`content.type is invalid`), which is
/// what a text-only endpoint answers to an `image_url` part. [`Error::
/// is_media_content_refusal`] is the typed half; the runner's text-only retry
/// keys on the same list so the two cannot disagree.
///
/// Deliberately narrow: a body that names no content type (a plain `400
/// invalid request`) matches nothing, because stripping media on an unrelated
/// rejection would drop context the operator attached and call it a fix.
pub fn is_media_content_refusal_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("content.type")
        || lower.contains("content type is invalid")
        || lower.contains("invalid_content_type")
}

fn excluded_by_non_2xx_status_suffix(message: &str) -> bool {
    let Some(position) = message.find("(status ") else {
        return false;
    };
    let digits = message[position + "(status ".len()..]
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect::<String>();
    match digits.parse::<u16>() {
        Ok(status) => status >= 400,
        Err(_) => true,
    }
}

/// Convert std::io::Error to OxAgent error
impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err.to_string())
    }
}

/// Convert anyhow::Error to OxAgent error
impl From<anyhow::Error> for Error {
    fn from(err: anyhow::Error) -> Self {
        Error::Config(err.to_string())
    }
}

/// Convert serde_json::Error to OxAgent error
impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Error::Serialization(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The watchdog is a spent per-attempt budget, so its classification must
    /// survive the fleet's failover wrapper — that wrapped text is exactly what
    /// the runner and the operator see when the last candidate timed out.
    #[test]
    fn the_turn_watchdog_classifies_through_the_failover_wrapper() {
        let direct = Error::Llm(format!(
            "{}: model turn exceeded 1800s (agent.loop.max_turn_seconds)",
            Error::TURN_WATCHDOG_MARKER
        ));
        assert!(direct.is_turn_watchdog());
        let wrapped = Error::Agent(format!(
            "All configured providers failed; last failure from 'mimo_v2_6_pro_big': {direct}"
        ));
        assert!(
            wrapped.is_turn_watchdog(),
            "a wrapped watchdog turn is still a watchdog turn"
        );
        // Everything else keeps its own verdict.
        assert!(!Error::Llm("HTTP error: 400 Bad Request".to_string()).is_turn_watchdog());
        assert!(!Error::Timeout("exceeded 30s".to_string()).is_turn_watchdog());
    }

    #[test]
    fn a_cancelled_task_join_classifies_as_cancellation_not_a_failure() {
        // The shutdown race: the runtime tears down while a store call's
        // spawn_blocking task is in flight. The join failure names the
        // cancellation — that is a clean exit, not a store failure.
        let cancelled = Error::Memory("Task join error: task 42 was cancelled".to_string());
        assert!(cancelled.is_task_join_cancellation());
        // A join failure with a real cause underneath is still a failure.
        let locked = Error::Memory("Task join error: database is locked".to_string());
        assert!(!locked.is_task_join_cancellation());
        // And the classifier is Memory-join-specific.
        assert!(!Error::Llm("task 1 was cancelled".to_string()).is_task_join_cancellation());
    }

    #[test]
    fn stream_decode_failures_match_the_transport_wordings_only() {
        // The mid-drain class and its non-streaming sibling.
        assert!(
            Error::Llm("Stream read failed: error decoding response body".to_string())
                .is_stream_decode_failure()
        );
        assert!(
            Error::Llm("Failed to parse response: invalid type".to_string())
                .is_stream_decode_failure()
        );
        // Status-bearing failures are classified by their status, not retried
        // as decode noise — a real rejection must not be re-sent.
        assert!(
            !Error::Llm("HTTP error: 400 Bad Request: bad body".to_string())
                .is_stream_decode_failure()
        );
        assert!(!Error::Llm(
            "Failed to parse response: invalid type (status 400, content-type text/html, body: …)"
                .to_string()
        )
        .is_stream_decode_failure());
        // A 2xx response whose body fails to parse is undecodable bytes, not
        // a rejection — the same recoverable class as a mid-stream cut (P13).
        // Live shape: the stub-provider e2e's truncated 200 body surfaced
        // exactly this wording and died unrecovered before the alignment.
        assert!(Error::Llm(
            "Failed to parse response: expected value at line 1 column 1 (status 200 OK, content-type application/json, body: {\"choices\": [{\"ind"
                .to_string()
        )
        .is_stream_decode_failure());
        assert!(Error::Llm(
            "Failed to parse response: invalid type (status 202 Accepted, content-type application/json, body: …)"
                .to_string()
        )
        .is_stream_decode_failure());
        // A malformed status suffix keeps the conservative exclusion.
        assert!(!Error::Llm(
            "Failed to parse response: invalid type (status oops, body: …)".to_string()
        )
        .is_stream_decode_failure());
        // Context-overflow bodies keep their own (compaction) path.
        assert!(
            !Error::Llm("This model's maximum context length is 128000 tokens".to_string())
                .is_stream_decode_failure()
        );
        // Non-Llm variants never match.
        assert!(!Error::Tool("Stream read failed".to_string()).is_stream_decode_failure());
    }

    #[test]
    fn tool_argument_parse_error_is_detected_and_categorized() {
        // Exact error string the OpenAI provider emits
        // (crates/llm-providers/src/openai.rs).
        let err = Error::Llm(
            "Failed to parse tool arguments: expected `,` or `}` at line 1 column 4515".to_string(),
        );
        assert!(err.is_tool_argument_parse_error());
        assert_eq!(err.category(), "tool_argument");

        // Unrelated LLM errors are not flagged as tool-argument errors.
        let model_err = Error::Llm("HTTP error: 500 internal".to_string());
        assert!(!model_err.is_tool_argument_parse_error());
        assert_eq!(model_err.category(), "model");

        // Non-Llm variants never match.
        assert!(!Error::Tool("boom".to_string()).is_tool_argument_parse_error());
    }

    #[test]
    fn context_overflow_is_detected_across_provider_phrasings() {
        // OpenAI / DeepSeek / OpenRouter-style message.
        let openai = Error::Llm(
            "HTTP error: 400 Bad Request: This model's maximum context length is 128000 tokens. \
             However, your messages resulted in 131072 tokens. Please reduce the length"
                .to_string(),
        );
        assert!(openai.is_context_overflow());
        // The "endpoint" phrasing some OpenAI-compatible gateways serve —
        // `maximum context` inside a JSON body must classify like the plain
        // phrasing.
        let endpoint = Error::Llm(
            "HTTP error: 400 Bad Request: {\"error\":{\"message\":\"This endpoint's \
             maximum context length is 1050000 tokens. However, you requested about \
             2819564 tokens (2817276 of text input, 2288 of tool input).\"}}"
                .to_string(),
        );
        assert!(endpoint.is_context_overflow());

        // Error-code style (e.g. GLM / strict API error bodies).
        assert!(
            Error::Llm("HTTP error: 400 Bad Request: context_length_exceeded".to_string())
                .is_context_overflow()
        );
        // Provider-specific phrasing.
        assert!(Error::Llm(
            "HTTP error: 400 Bad Request: prompt is too long: 220000 tokens > 200000 maximum"
                .to_string()
        )
        .is_context_overflow());
        // Non-overflow failures are not flagged.
        assert!(
            !Error::Llm("HTTP error: 400 Bad Request: invalid model id".to_string())
                .is_context_overflow()
        );
        assert!(
            !Error::Llm("HTTP error: 429 rate limit exceeded".to_string()).is_context_overflow()
        );
        assert!(!Error::Tool("context length issues".to_string()).is_context_overflow());
    }

    #[test]
    fn quota_limit_classifier_matches_usage_windows_not_rate_bursts() {
        // The Z.AI usage-window phrasing llm-providers produces (with the
        // provider-clock reset the quota park keys off).
        assert!(Error::Llm(
            "HTTP error: 429 Too Many Requests: GLM Coding Plan usage limit reached \
             (code 1308): the window resets at 2026-10-07 06:30:33 (provider clock)"
                .to_string()
        )
        .is_quota_limit());
        // Snake-case body codes and generic quota wording.
        assert!(Error::Llm("HTTP error: 429: usage_limit_exceeded".to_string()).is_quota_limit());
        assert!(
            Error::Llm("HTTP error: 429: quota exceeded for project".to_string()).is_quota_limit()
        );
        // A plain rate-limit burst is transient — the standard breaker owns
        // it, not the quota park.
        assert!(
            !Error::Llm("HTTP error: 429 Too Many Requests: slow down".to_string())
                .is_quota_limit()
        );
        assert!(!Error::Tool("usage limit".to_string()).is_quota_limit());
        // The aggregator wrapper: a 429 whose body hides behind
        // `server_error` / "Upstream request failed" is a window refusal in
        // disguise — park it (the observed storm body verbatim).
        assert!(Error::Llm(
            "HTTP error: 429 Too Many Requests: {\"error\":{\"type\":\"server_error\",\
             \"message\":\"Upstream request failed: Rate limit exceeded. Please try again \
             later.\"}}"
                .to_string()
        )
        .is_quota_limit());
        // …but the same phrase on a non-429 stays with the standard breaker,
        // and a 429 without the wrapper does too.
        assert!(
            !Error::Llm("HTTP error: 500: Upstream request failed".to_string()).is_quota_limit()
        );
    }

    #[test]
    fn unknown_audio_variant_is_a_media_refusal_not_a_bad_clip() {
        let refusal = "422 Unprocessable Entity: messages[5].content[1]: unknown variant `input_audio`, expected one of `text`, `image_url`, `file`";
        assert!(Error::Llm(refusal.into()).is_audio_content_refusal());
        assert!(!is_media_content_refusal_text(refusal));
        for unrelated in [
            "422 Unprocessable Entity: invalid input_audio.data",
            "unknown variant `video`, expected one of `text`, `input_audio`",
            "unknown variant `input_audio_format`",
        ] {
            assert!(!is_audio_content_refusal_text(unrelated));
        }
    }

    #[test]
    fn the_media_refusal_matcher_takes_only_content_type_bodies() {
        // The GLM 1210 body a text-only endpoint answers to an image part.
        assert!(Error::Llm(
            "400 Bad Request: {\"error\":{\"code\":\"1210\",\"message\":\"content.type is invalid\"}}"
                .to_string()
        )
        .is_media_content_refusal());
        assert!(is_media_content_refusal_text("content type is invalid"));
        assert!(is_media_content_refusal_text("invalid_content_type"));
        // A rejection that names no content type must not be read as one:
        // stripping media there would drop operator context and call it a fix.
        assert!(
            !Error::Llm("400 Bad Request: invalid request".to_string()).is_media_content_refusal()
        );
        assert!(
            !Error::Llm("This model's maximum context length is 8192".to_string())
                .is_media_content_refusal()
        );
        assert!(!Error::Tool("content.type is invalid".to_string()).is_media_content_refusal());
    }

    #[test]
    fn f1_an_exhausted_balance_and_a_rejected_credential_are_parked_classes() {
        // The measured prepaid-balance refusal: a spent window with a body the
        // quota matcher did not know, so the profile re-entered it every send.
        let balance = Error::Llm(
            "HTTP error: 429 Too Many Requests: {\"code\":1113,\"message\":\"Insufficient \
             balance or no resource package\"}"
                .to_string(),
        );
        assert!(balance.is_quota_limit());
        assert!(!balance.is_parked_auth());

        // The measured cookie refusal: a stable credential failure, not a
        // transport blip, so it parks instead of only tripping the breaker.
        let cookie =
            Error::Llm("HTTP error: 401 Unauthorized: No cookie auth credentials".to_string());
        assert!(cookie.is_parked_auth());
        assert!(!cookie.is_quota_limit());

        // A transient burst and a request-policy 403 stay with the standard
        // breaker: parking either would hide a working profile for an hour.
        let burst = Error::Llm("HTTP error: 429 Too Many Requests: slow down".to_string());
        assert!(!burst.is_parked_auth());
        assert!(!burst.is_quota_limit());
        let policy = Error::Llm("HTTP error: 403 Forbidden: request blocked by policy".to_string());
        assert!(!policy.is_parked_auth());
    }
}
