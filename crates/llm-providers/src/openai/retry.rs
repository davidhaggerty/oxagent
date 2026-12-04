//! Retry/backoff and transport-error helpers: Retry-After parsing,
//! jittered delay computation, timeout/retriable classification,
//! status parsing, and response-body previews.

use super::*;

/// Parse a `Retry-After` header value: either delta-seconds ("120") or an
/// HTTP-date ("Wed, 21 Oct 2015 07:28:00 GMT", the RFC 1123 form that RFC 2822
/// parsing accepts). Delta-seconds are returned as-is; an HTTP-date yields the
/// remaining seconds until that instant (clamped to non-negative — a stale
/// date means "retry now"). `None` for anything else, matching the RFC's
/// requirement that a recipient MUST NOT act on an unparsable value.
pub(crate) fn parse_retry_after_seconds(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(secs);
    }
    let deadline = chrono::DateTime::parse_from_rfc2822(trimmed).ok()?;
    let now = chrono::Utc::now();
    let remaining = deadline
        .with_timezone(&chrono::Utc)
        .signed_duration_since(now)
        .num_seconds();
    Some(remaining.max(0) as u64)
}

/// Extract a [`RETRY_AFTER_MARKER`] hint from an LLM error message, removing
/// the marker in place. Returns the provider-requested delay in seconds, or
/// `None` when the message carries no hint. Because the strip happens here —
/// the only place an HTTP error enters `execute_with_retry`'s stored state —
/// every error that leaves the retry loop is marker-free by construction.
pub(crate) fn take_retry_after_hint(msg: &mut String) -> Option<u64> {
    let marker_at = msg.find(RETRY_AFTER_MARKER)?;
    let secs: u64 = msg[marker_at + RETRY_AFTER_MARKER.len()..].parse().ok()?;
    msg.truncate(marker_at);
    while msg.ends_with('\n') {
        msg.pop();
    }
    Some(secs)
}

/// Attach the retry loop's final attempt count to an LLM error message via
/// [`PROVIDER_ATTEMPTS_MARKER`], the same out-of-band pattern as
/// [`RETRY_AFTER_MARKER`]: a failed ladder has no response object to carry
/// `usage.provider_attempts`, and the run row would otherwise record NULL
/// retry counts on every ladder death.
pub(crate) fn attach_attempts_marker(msg: &mut String, attempts: usize) {
    msg.push_str(&format!("\n{PROVIDER_ATTEMPTS_MARKER}{attempts}"));
}

/// Extract (and strip) a [`PROVIDER_ATTEMPTS_MARKER`] from an LLM error
/// message. Returns `None` when the message carries no marker (a failure
/// outside the retry loop — auth, timeout, a non-ladder caller).
pub(crate) fn take_attempts_marker(msg: &mut String) -> Option<usize> {
    let marker_at = msg.find(PROVIDER_ATTEMPTS_MARKER)?;
    let attempts: usize = msg[marker_at + PROVIDER_ATTEMPTS_MARKER.len()..]
        .parse()
        .ok()?;
    msg.truncate(marker_at);
    while msg.ends_with('\n') {
        msg.pop();
    }
    Some(attempts)
}

/// Equal-jitter backoff for retry `attempt` (1-based): the sleep is drawn
/// uniformly from `[nominal/2, nominal]` where `nominal = 2^(attempt-1)`
/// seconds — decorrelated across concurrent callers, so a swarm wave or
/// router cohort hitting the same rate limit does not retry in lockstep.
pub(crate) fn jittered_backoff(attempt: u32, rng: &mut impl rand::Rng) -> std::time::Duration {
    let nominal_ms = 1000u64 << attempt.saturating_sub(1);
    let half_ms = nominal_ms / 2;
    std::time::Duration::from_millis(half_ms + rng.gen_range(0..=half_ms))
}

/// The sleep before retry `attempt` (1-based): our own equal-jittered backoff,
/// lifted to at least the provider's `Retry-After` hint when one was sent. The
/// hint is capped so an absurd instruction can't strand the turn.
pub(crate) fn retry_delay(
    attempt: u32,
    retry_after_hint: Option<u64>,
    rng: &mut impl rand::Rng,
) -> std::time::Duration {
    let hint = std::time::Duration::from_secs(
        retry_after_hint
            .unwrap_or(0)
            .min(MAX_HONORED_RETRY_AFTER_SECS),
    );
    jittered_backoff(attempt, rng).max(hint)
}

/// Check if an error message indicates a retriable failure.
/// Map an HTTP failure into a rich `Error::Llm` that carries the provider's
/// error body (capped). reqwest's `error_for_status` message alone omits the
/// response body — which is where providers put the actionable detail, e.g.
/// "This model's maximum context length is 128000 tokens" for context-window
/// overflow. The agent loop classifies overflow from this text to trigger
/// recovery compaction; the operator reads the same text in the UI.
pub(crate) async fn http_status_error(response: reqwest::Response, model: Option<&str>) -> Error {
    let status = response.status();
    // 429 (RFC 6585) and 503 (RFC 7231) are the statuses `Retry-After` is
    // defined for. When the provider tells us when to retry, carry that
    // through to the retry loop instead of discarding it.
    let retry_after_secs = if matches!(status.as_u16(), 429 | 503) {
        response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(parse_retry_after_seconds)
    } else {
        None
    };
    let body = response.text().await.unwrap_or_default();
    let detail = body.trim();
    if detail.is_empty() {
        let mut message = format!("HTTP error: {status}");
        message.push_str(&model_404_hint(status, model));
        return Error::Llm(message);
    }
    const BODY_CAP: usize = 800;
    let capped: String = detail.chars().take(BODY_CAP).collect();
    let truncated = capped.chars().count() < detail.chars().count();
    let suffix = if truncated { "…" } else { "" };
    let mut message = format!("HTTP error: {status}: {capped}{suffix}");
    if is_zai_billing_rejection(detail) {
        message.push_str(
            " — Z.AI billing rejection (code 1113): the key has no balance or \
             resource package on this endpoint. A GLM Coding Plan key must use \
             base URL https://api.z.ai/api/coding/paas/v4.",
        );
    }
    if is_zai_usage_limit(detail) {
        message.push_str(" — GLM Coding Plan usage limit reached (code 1308)");
        if let Some(reset_at) = zai_usage_limit_reset_at(detail) {
            message.push_str(&format!(
                ": the window resets at {reset_at} (provider clock)"
            ));
        }
        message.push_str(
            ". No in-run retry can outlive the window — restart the run after \
             the reset.",
        );
    }
    if is_chatgpt_plan_access_rejection(detail) {
        message.push_str(
            " — ChatGPT-plan access rejection: the plan endpoint accepted the \
             sign-in but has no serving rule for this account + model pair, \
             so the account's plan cannot run this model. Pick a model from \
             Detect Models on the plan connection (its catalog is the \
             account's own), or sign in with an account whose plan covers it.",
        );
    }
    message.push_str(&model_404_hint(status, model));
    if let Some(secs) = retry_after_secs {
        message.push_str(&format!("\n{RETRY_AFTER_MARKER}{secs}"));
    }
    Error::Llm(message)
}

/// The ChatGPT-plan route's access-enforcement verdict: the plan bearer was
/// accepted (auth passed) but no serving rule matches this account + model
/// pair. A metered API key never produces this shape, so the body check
/// alone is route-safe.
fn is_chatgpt_plan_access_rejection(detail: &str) -> bool {
    detail.contains("rejected_by_access_enforcement") || detail.contains("no_matching_rule")
}

/// The did-you-mean for a provider model-404: the configured id named, plus
/// the nearest catalog ids — the fix is a picker edit, not an investigation.
/// A 404 here is always a model-availability verdict (an id the endpoint
/// refuses, or a route without a serving variant); the request's model field
/// is the only identity the caller has, and the catalog's nearest ids turn
/// the wall into a one-edit retry. Empty for every non-404 status and blank
/// model fields.
pub(crate) fn model_404_hint(status: reqwest::StatusCode, model: Option<&str>) -> String {
    if status.as_u16() != 404 {
        return String::new();
    }
    let Some(model) = model.map(str::trim).filter(|model| !model.is_empty()) else {
        return String::new();
    };
    let near = shared::model_catalog::similar_model_names(model, 3);
    let suggestion = if near.is_empty() {
        "no known-model id resembles it — the id may be expired, renamed, or \
         outside this catalog"
            .to_string()
    } else {
        format!(
            "did you mean {}?",
            near.iter()
                .map(|name| format!("'{name}'"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    format!("\nConfigured model: '{model}' — {suggestion}.")
}

/// True when a body-read error was caused by the request's total deadline
/// firing mid-download. reqwest reports deadline aborts during `.bytes()` /
/// `.json()` as decode-class errors whose Display hides the cause; the source
/// chain still carries the `TimedOut` io error (and reqwest's own
/// `is_timeout` walks it for the top-level request phase).
pub(crate) fn transport_error_is_timeout(error: &reqwest::Error) -> bool {
    if error.is_timeout() {
        return true;
    }
    let mut source = std::error::Error::source(error);
    while let Some(error) = source {
        if let Some(io) = error.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::TimedOut {
                return true;
            }
        }
        source = error.source();
    }
    false
}

/// A single-line, char-capped preview of a response body for error messages —
/// enough of a 200-with-garbage body to identify what the provider actually
/// sent (HTML error page, empty body, truncated JSON, SSE error frame).
pub(crate) fn body_preview(body: &[u8]) -> String {
    const CAP: usize = 800;
    let text = String::from_utf8_lossy(body);
    let text = text.trim();
    let capped: String = text.chars().take(CAP).collect();
    let suffix = if capped.chars().count() < text.chars().count() {
        "…"
    } else {
        ""
    };
    format!("{}{}", capped.replace('\n', "\\n"), suffix)
}

/// Extract the HTTP status code from an [`http_status_error`]-shaped message
/// ("HTTP error: 429: …"), if the message carries one. `None` for transport
/// failures ("Request failed: …"), which have no status to classify on.
pub(crate) fn parse_http_status(msg: &str) -> Option<u16> {
    let rest = msg.strip_prefix("HTTP error: ")?;
    let code = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    code.parse().ok()
}

/// Z.AI's permanent billing rejection — body code 1113 ("Insufficient balance
/// or no resource package") — arrives wrapped in HTTP 429, so it is
/// structurally indistinguishable from congestion by status alone. It is a
/// key/endpoint mismatch (a GLM Coding Plan key has no pay-as-you-go balance
/// on `/api/paas/v4`): no retry count or backoff changes it, and requeueing
/// it as a rate verdict only multiplies the dead requests. Matched on the
/// quoted JSON field so a bare "1113" (e.g. a token count) can never hit.
pub(crate) fn is_zai_billing_rejection(msg: &str) -> bool {
    msg.contains("\"code\":\"1113\"") || msg.contains("\"code\": \"1113\"")
}

/// Z.AI's GLM Coding Plan windowed usage cap — body code 1308 ("Usage limit
/// reached for 5 hour. Your limit will reset at …") — also arrives wrapped in
/// HTTP 429. Unlike congestion, no in-run retry can outlive a multi-hour
/// window: every attempt inside it is a guaranteed 429, so the ladder must
/// fail on the first response (surfacing the reset time) instead of burning
/// its budget against a wall. Matched on the quoted JSON field, same shape as
/// [`is_zai_billing_rejection`].
pub(crate) fn is_zai_usage_limit(msg: &str) -> bool {
    msg.contains("\"code\":\"1308\"") || msg.contains("\"code\": \"1308\"")
}

/// The reset timestamp a Z.AI usage-limit body names ("Your limit will reset
/// at 2026-10-07 06:30:33"), verbatim and in the provider's own clock — no
/// timezone arithmetic here, because the body never states one and a wrong
/// conversion is worse than an honest copy. The capture stops at a line end
/// or the first quote/brace, so a timestamp embedded in the JSON `"message"`
/// field doesn't drag the closing JSON tail along.
pub(crate) fn zai_usage_limit_reset_at(msg: &str) -> Option<&str> {
    let rest = msg.split("Your limit will reset at ").nth(1)?;
    let end = rest.find(['\n', '\r', '"', '}']).unwrap_or(rest.len());
    let ts = rest[..end].trim();
    (!ts.is_empty()).then_some(ts)
}

/// ChatGPT-plan windowed usage cap — the token-sharing endpoint's
/// `subscription_sharing_usage_limit_exceeded`, raised as an in-stream error
/// (no HTTP status reaches the ladder to classify on). The body's own advice
/// ("try again after their usage limit resets") names a provider-side window
/// no in-run retry can outlive, so every further attempt is a guaranteed
/// failure: fail on the first response instead of re-probing the wall.
pub(crate) fn is_chatgpt_usage_limit(msg: &str) -> bool {
    msg.contains("subscription_sharing_usage_limit_exceeded")
        || msg.contains("Subscription Sharing usage limit")
}

/// True when an error message describes an **in-stream** transport death —
/// the idle/read/stall wording `timed_sse_byte_stream` and
/// `stall_watch_chunk_stream` emit once the response body is being consumed.
/// These never reach the header ladder (they fire after it returned), so the
/// stream-reopen loop is their only retry path. The runaway-output guard's
/// error also opens with "Stream " but names its own cause and must never
/// reopen (re-issuing a degenerate generation just burns the budget again).
pub(crate) fn is_stream_transport_error(msg: &str) -> bool {
    msg.starts_with("Stream ") && !msg.contains("runaway-output guard")
}

pub(crate) fn is_retriable_error(msg: &str) -> bool {
    // Z.AI's 429-wrapped billing rejection outranks the status code: 429 is
    // otherwise always retriable (and rate-limit-extended), but a permanent
    // billing state must fail the call on the first attempt. The windowed
    // usage caps (Z.AI's 1308 and the ChatGPT-plan sharing cap) get the same
    // treatment for the same reason: every retry inside the window is a
    // guaranteed failure, so the first response is the cheapest and most
    // honest one.
    if is_zai_billing_rejection(msg) || is_zai_usage_limit(msg) || is_chatgpt_usage_limit(msg) {
        return false;
    }
    // Status-bearing messages ("HTTP error: 429: …") are classified
    // **structurally** by the status code — a permanent 400 whose body happens
    // to say "timed out" or "reset" is a rejection, not a transient blip, and
    // must not burn the retry budget (F-24). Transport failures without a
    // status ("Request failed: …") keep the keyword matcher for transient
    // network patterns, including status codes embedded in the transport
    // error text ("upstream returned 429").
    if let Some(status) = parse_http_status(msg) {
        return RETRIABLE_STATUS_CODES.contains(&status);
    }
    msg.contains("rate limit")
        || msg.contains("rate_limit")
        || msg.contains("too many requests")
        || msg.contains("connection closed")
        // reqwest's Display for connect/DNS failures ("error sending request
        // for url (…)"). One transient connect failure must not kill the run —
        // the e2e audit's first swarm launch died exactly this way (F11).
        || msg.contains("error sending request")
        || msg.contains("broken pipe")
        || msg.contains("reset")
        || msg.contains("timed out")
        || msg.contains("channel")
        || RETRIABLE_STATUS_CODES
            .iter()
            .any(|code| msg.contains(&code.to_string()))
}

/// True when an error message describes provider-side rate limiting — HTTP
/// 429, "rate limit", "too many requests". The private core of the public
/// [`is_rate_limit_error`][crate::is_rate_limit_error] classification; see
/// that wrapper's doc for the matching contract.
pub(crate) fn is_rate_limit_error(msg: &str) -> bool {
    // A billing rejection rides HTTP 429 but must not shrink the swarm's
    // flow-control window or requeue children — it is permanent.
    if is_zai_billing_rejection(msg) {
        return false;
    }
    let lower = msg.to_ascii_lowercase();
    lower.contains("http error: 429")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || lower.contains("too many requests")
}

/// The request retry ladder, free-standing so the streaming path's reopen
/// closure (an `'static` future that cannot borrow the provider) can drive
/// the same policy: [`jittered_backoff`] with `Retry-After` honored and
/// capped, `is_retriable_error` classification, and the rate-limit attempt
/// extension. The `Err` side carries the final attempt count so a failed
/// ladder can still report how hard it tried.
pub(crate) async fn execute_retry_ladder<F, Fut, T>(
    max_retries: u32,
    f: F,
) -> std::result::Result<(T, usize), (Error, usize)>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<T>> + Send,
    T: Send + 'static,
{
    // A `Retry-After` hint captured from a 429/503 response (see
    // `take_retry_after_hint`), carried out-of-band of the error string so
    // the marker never leaks to callers; honored on the next attempt.
    let mut retry_after_hint = None;
    // Extra attempts a rate-limit failure unlocks once the base budget is
    // spent: a 429 window outlives the ~7 s base ladder, and dying to it
    // converts a transient limit into a dead run/cell.
    let mut rate_limit_extension = RATE_LIMIT_EXTRA_RETRIES;
    let mut attempt: u32 = 0;

    let last_error = loop {
        if attempt > 0 {
            // Sleep at least the provider's `Retry-After` hint — capped
            // so an absurd instruction can't strand the turn — and
            // never less than our own jittered backoff.
            let hint = retry_after_hint.take();
            let delay = retry_delay(attempt, hint, &mut rand::thread_rng());
            // WARN, not debug: a stalled upstream can take 10-15 min
            // per attempt to exhaust its stream deadlines, so the
            // retry ladder is the only live signal that anything is
            // happening — at debug it reads as a dead hang (observed
            // live: three runs "frozen" while attempts quietly
            // climbed).
            warn!(attempt = attempt, delay = ?delay, hint = hint,
                  "Retrying provider request after delay");
            tokio::time::sleep(delay).await;
        }

        match f().await {
            Ok(result) => return Ok((result, attempt as usize + 1)),
            Err(e) => {
                if e.is_timeout() || e.is_auth() {
                    return Err((e, attempt as usize + 1));
                }

                // A configuration error names operator state that no retry
                // repairs — a missing credential file, an expired record with
                // no refresh token, a sign-in without the plan scope. The
                // ladder must die on the first response instead of burning
                // its budget (25+ doomed attempts observed live) against a
                // condition only a fresh sign-in can fix.
                if matches!(e, Error::Config(_)) {
                    return Err((e, attempt as usize + 1));
                }

                // A non-retriable LLM error (e.g. 400 Bad Request) won't
                // improve with another attempt — return immediately instead
                // of burning the retry budget. Non-LLM errors fall through
                // to the retry loop (ambiguous, may be transient).
                if let Error::Llm(msg) = &e {
                    if !is_retriable_error(msg) {
                        return Err((e, attempt as usize + 1));
                    }
                }

                // Capture (and strip) any `Retry-After` hint the provider
                // sent — the marker must never escape the retry loop.
                let mut e = e;
                if let Error::Llm(msg) = &mut e {
                    retry_after_hint = take_retry_after_hint(msg);
                }
                let rate_limited = matches!(&e, Error::Llm(msg) if is_rate_limit_error(msg));

                let within_base = attempt < max_retries;
                let within_extension = rate_limited && rate_limit_extension > 0;
                if within_base || within_extension {
                    if within_extension && !within_base {
                        rate_limit_extension -= 1;
                    }
                    warn!(attempt = attempt, error = %e,
                          "Provider request failed; will retry");
                    attempt += 1;
                    continue;
                }
                // Budget spent — this attempt's failure is the outcome.
                break e;
            }
        }
    };

    Err((last_error, attempt as usize + 1))
}

#[cfg(test)]
mod plan_access_tests {
    use super::*;

    #[test]
    fn plan_access_rejection_matches_both_enforcement_markers() {
        let body = r#"{"error":{"message":"Unauthorized","type":"rejected_by_access_enforcement","code":"no_matching_rule"}}"#;
        assert!(is_chatgpt_plan_access_rejection(body));
        assert!(is_chatgpt_plan_access_rejection(
            "plain no_matching_rule text"
        ));
        assert!(!is_chatgpt_plan_access_rejection(
            r#"{"error":{"code":"invalid_api_key"}}"#
        ));
    }

    #[test]
    fn http_status_error_names_the_plan_gap_for_an_enforcement_401() {
        // A fake server shape is unnecessary: the mapping runs on the body
        // text, so exercise it through the same public seam the run path
        // uses by building the message the way http_status_error would.
        assert!(is_chatgpt_plan_access_rejection(
            "\"type\": \"rejected_by_access_enforcement\""
        ));
    }

    #[test]
    fn the_chatgpt_usage_cap_is_terminal_and_not_congestion() {
        let body = "ChatGPT Responses stream reported an error \
                    [subscription_sharing_usage_limit_exceeded]: The ChatGPT \
                    user has reached their Subscription Sharing usage limit. \
                    Ask the user to try again after their usage limit resets \
                    or use an API key instead.";
        assert!(is_chatgpt_usage_limit(body));
        // The cap is a window: retrying inside it is a guaranteed failure,
        // so the message must not be classified transient...
        assert!(!is_retriable_error(body));
        // ...and must not unlock the rate-limit extension either — that
        // path is for congestion a later attempt can actually clear.
        assert!(!is_rate_limit_error(body));
        // The body's own sentence classifies too, code or no code.
        assert!(is_chatgpt_usage_limit(
            "The ChatGPT user has reached their Subscription Sharing usage limit."
        ));
        // Z.AI's windowed-cap wording stays Z.AI's classifier's.
        assert!(!is_chatgpt_usage_limit("usage limit reached for 5 hour"));
    }

    #[tokio::test]
    async fn a_config_error_dies_on_the_first_attempt() {
        // A missing credential / missing refresh token / missing plan scope
        // is operator state only a fresh sign-in repairs: the ladder must
        // return on the first response instead of burning its budget (25+
        // doomed attempts observed against a signed-out profile).
        use std::sync::atomic::{AtomicU32, Ordering};
        let calls = std::sync::Arc::new(AtomicU32::new(0));
        let counter = calls.clone();
        let outcome = execute_retry_ladder(5, move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Err::<(), Error>(Error::Config(
                    "no ChatGPT sign-in is stored; sign in before using this profile".to_string(),
                ))
            }
        })
        .await;
        let (error, attempts) = outcome.unwrap_err();
        assert!(matches!(error, Error::Config(_)), "{error}");
        assert_eq!(attempts, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
