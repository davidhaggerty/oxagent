//! Operator AI commit-message drafting.
//!
//! A one-shot provider call over the session workspace's *real* git repo —
//! the working-tree diff against HEAD plus untracked file names — returning
//! a draft commit message the operator can edit before committing. Pure read
//! of the repository plus one provider call; it never stages, commits, or
//! touches the index. The provider is the session's pinned agent, falling
//! back to the configured default agent (the same resolution the gateway's
//! session-title generation uses).

use std::sync::Arc;
use std::time::Duration;

use shared::error::{Error, Result};

use crate::llm_providers::ChatMessage;
use crate::OxAgentRuntime;

/// How long the provider call may run before the route gives up (cosmetic
/// surface — the operator is waiting on the reply, but a hung provider must
/// not hold the request forever).
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(60);

/// Upper bound on the returned draft: a provider ignoring the system prompt
/// cannot turn the route into an unbounded transcript write.
const MAX_MESSAGE_CHARS: usize = 1_200;

/// Draft a commit message for the session workspace's repository changes.
/// `note` is an optional operator steer ("focus on the migration", …).
pub async fn draft_commit_message(
    runtime: &OxAgentRuntime,
    session_id: &str,
    note: Option<&str>,
) -> Result<String> {
    let workspace = crate::checkpoints::session_workspace(runtime, session_id).await?;
    let repo = crate::git::repo_toplevel(&workspace).await.ok_or_else(|| {
        Error::Agent(format!(
            "session workspace {} is not inside a git repository",
            workspace.display()
        ))
    })?;
    let material = crate::git::diff_head_material(&repo).await?;
    if material.trim().is_empty() {
        return Err(Error::Agent(
            "the working tree is clean — nothing to describe".to_string(),
        ));
    }

    let provider = resolve_provider(runtime, session_id).await?;
    let messages = build_messages(&material, note);
    let response = tokio::time::timeout(PROVIDER_TIMEOUT, provider.chat(&messages, &[]))
        .await
        .map_err(|_| Error::Agent("commit-message drafting timed out".to_string()))??;
    let message = clean_message(&response.content);
    if message.is_empty() {
        return Err(Error::Agent(
            "the provider returned an empty commit message".to_string(),
        ));
    }
    Ok(message)
}

/// The session's pinned agent, else the configured default agent — the
/// same order the runner itself uses to pick a brain.
async fn resolve_provider(
    runtime: &OxAgentRuntime,
    session_id: &str,
) -> Result<Arc<dyn llm_providers::LLMProvider>> {
    let agents = runtime.generation().agents.clone();
    let pinned = {
        let meta = runtime.sessions().metadata(&session_id.to_string()).await;
        crate::agent::selected_agent(meta.as_ref())
    };
    // A stored pin naming a profile that was deleted resolves to nothing:
    // draft on the default instead of failing the whole message on a stale pick.
    if let Some(name) = pinned {
        if let Ok(provider) = agents.provider_for(&name) {
            return Ok(provider);
        }
    }
    let name = runtime
        .generation()
        .config
        .multi_agent
        .default_agent
        .clone()
        .ok_or_else(|| Error::Agent("no agent configured for commit-message drafting".into()))?;
    agents.provider_for(&name)
}

/// Build the one-shot request: system rules, the capped diff material, and
/// the optional operator note.
fn build_messages(material: &str, note: Option<&str>) -> Vec<ChatMessage> {
    let mut user = String::from("Repository diff:\n\n");
    user.push_str(material);
    if let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) {
        user.push_str("\n\nOperator note: ");
        user.push_str(note);
    }
    vec![
        ChatMessage::text(
            "system",
            include_str!("../../../prompts/commit-message-system.md"),
        ),
        ChatMessage::text("user", &user),
    ]
}

/// Strip the wrapping a chatty provider loves (code fences, surrounding
/// quotes) and hard-cap the result at [`MAX_MESSAGE_CHARS`] on a char
/// boundary.
fn clean_message(raw: &str) -> String {
    let mut text = raw.trim();
    // One fenced block: ```\n...\n``` or ```text\n...\n```.
    if let Some(inner) = text
        .strip_prefix("```")
        .and_then(|rest| rest.split_once('\n').map(|(_, body)| body).or(Some(rest)))
        .map(|body| body.strip_suffix("```").unwrap_or(body))
    {
        text = inner.trim();
    }
    if text.len() >= 2
        && (text.starts_with('"') && text.ends_with('"')
            || text.starts_with('\'') && text.ends_with('\''))
    {
        text = &text[1..text.len() - 1];
    }
    let mut end = text.len().min(MAX_MESSAGE_CHARS);
    while end < text.len() && !text.is_char_boundary(end) {
        end += 1;
    }
    text[..end].trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_message_strips_fences_and_quotes() {
        assert_eq!(clean_message("Fix the bug"), "Fix the bug");
        assert_eq!(clean_message("  Fix the bug  "), "Fix the bug");
        assert_eq!(clean_message("```\nFix the bug\n```"), "Fix the bug");
        assert_eq!(clean_message("```text\nFix the bug\n```"), "Fix the bug");
        assert_eq!(clean_message("\"Fix the bug\""), "Fix the bug");
        // An unterminated fence still strips: the first line is treated as
        // the language tag and the rest as the message body.
        assert_eq!(clean_message("```text\nFix the bug"), "Fix the bug");
    }

    #[test]
    fn clean_message_caps_on_a_char_boundary() {
        let long = "x".repeat(MAX_MESSAGE_CHARS + 50);
        assert_eq!(clean_message(&long).len(), MAX_MESSAGE_CHARS);
        // A multibyte character straddling the cap survives whole.
        let multibyte = "é".repeat(MAX_MESSAGE_CHARS / 2 + 10);
        let cleaned = clean_message(&multibyte);
        assert!(cleaned.chars().count() <= MAX_MESSAGE_CHARS / 2 + 10);
        assert!(cleaned.ends_with('é'));
    }

    #[test]
    fn build_messages_appends_a_nonempty_note_only() {
        let messages = build_messages("diff --git a/x b/x", Some("  focus on the migration  "));
        assert_eq!(messages.len(), 2);
        assert!(messages[1]
            .content
            .text_content()
            .contains("Operator note: focus on the migration"));

        let messages = build_messages("diff", Some("   "));
        assert!(!messages[1].content.text_content().contains("Operator note"));

        let messages = build_messages("diff", None);
        assert!(!messages[1].content.text_content().contains("Operator note"));
    }
}
