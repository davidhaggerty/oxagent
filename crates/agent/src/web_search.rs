//! Web-search provider trait and DTOs.
//!
//! The `web_search` agent tool reduces through a [`WebSearchProvider`] built
//! from `[web_search]` config. DuckDuckGo ships keyless as the default;
//! Tavily/Brave/Exa plug in behind the same trait when
//! `[web_search] api_key_ref` resolves. Every implementation lives in
//! [`crate::web_search_tools`], and that module also resolves the configured
//! provider, so this trait's home is here rather than in the workspace's
//! shared vocabulary crate. [`crate::web_search_tools::WebSearchTool::new`]
//! still takes an injected `Arc<dyn WebSearchProvider>`, so a backend
//! implemented outside this crate remains possible.

use async_trait::async_trait;

use shared::error::Result;

/// A single organic-search hit. All fields are plain text ready to render
/// straight into the model's tool output — no further cleaning required.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchHit {
    /// Result title (already trimmed/de-escaped).
    pub title: String,
    /// Absolute result URL (already decoded — DuckDuckGo wraps links in a
    /// redirect stem that must be unwrapped before display).
    pub url: String,
    /// One- or two-line snippet summarizing the page.
    pub snippet: String,
}

/// A completed search. `answer` is `None` for backends that return only ranked
/// links (DuckDuckGo, Brave); Tavily populates it with its synthesized LLM
/// answer, which the tool prepends to the result list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebSearchResult {
    /// Ranked hits, best first. Truncated to `max_results` by the caller.
    pub hits: Vec<WebSearchHit>,
    /// Optional synthesized answer (Tavily). Rendered above the hit list.
    pub answer: Option<String>,
}

impl WebSearchResult {
    /// Render the result as the model-facing tool output: an optional answer
    /// block, then a numbered `title / url / snippet` list. Empty results
    /// produce a clear "no results" line so the model knows the query ran.
    pub fn render(&self) -> String {
        let mut out = String::new();
        if let Some(answer) = &self.answer {
            if !answer.trim().is_empty() {
                out.push_str("Answer: ");
                out.push_str(answer.trim());
                out.push_str("\n\n");
            }
        }
        if self.hits.is_empty() {
            return if out.is_empty() {
                "No results found.".to_string()
            } else {
                out.trim_end().to_string()
            };
        }
        for (idx, hit) in self.hits.iter().enumerate() {
            out.push_str(&format!(
                "{}. {}\n   {}\n   {}\n",
                idx + 1,
                hit.title,
                hit.url,
                hit.snippet
            ));
        }
        out.trim_end().to_string()
    }
}

/// A web-search backend. Implementations live in `crates/agent`
/// (`DuckDuckGoProvider` ships; Tavily/Brave/Exa follow). The provider is
/// constructed once at runtime-generation build time from `[web_search]`
/// config and held inside the tool struct, so there is no per-call dispatch
/// cost and no secret re-resolution.
#[async_trait]
pub trait WebSearchProvider: Send + Sync + std::fmt::Debug {
    /// Run `query`, returning at most `max_results` ranked hits. Implementations
    /// should clamp `max_results` to their own sane bounds and never panic on
    /// markup drift — a transient upstream change yields an empty result, not a
    /// tool failure.
    async fn search(&self, query: &str, max_results: usize) -> Result<WebSearchResult>;

    /// Backend identifier for telemetry/debug (`"duckduckgo"`, `"tavily"`, …).
    fn name(&self) -> &'static str;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_empty_hits_without_answer() {
        let result = WebSearchResult::default();
        assert_eq!(result.render(), "No results found.");
    }

    #[test]
    fn render_hits_as_numbered_list() {
        let result = WebSearchResult {
            hits: vec![
                WebSearchHit {
                    title: "Rust".to_string(),
                    url: "https://rust-lang.org".to_string(),
                    snippet: "A language empowering everyone.".to_string(),
                },
                WebSearchHit {
                    title: "Cargo".to_string(),
                    url: "https://doc.rust-lang.org/cargo".to_string(),
                    snippet: "The Rust package manager.".to_string(),
                },
            ],
            answer: None,
        };
        let rendered = result.render();
        assert!(rendered.contains("1. Rust"));
        assert!(rendered.contains("https://rust-lang.org"));
        assert!(rendered.contains("A language empowering everyone."));
        assert!(rendered.contains("2. Cargo"));
        assert!(!rendered.ends_with('\n'));
    }

    #[test]
    fn render_prepends_answer_when_present() {
        let result = WebSearchResult {
            hits: vec![WebSearchHit {
                title: "T".to_string(),
                url: "u".to_string(),
                snippet: "s".to_string(),
            }],
            answer: Some("  It is Rust.  ".to_string()),
        };
        let rendered = result.render();
        assert!(rendered.starts_with("Answer: It is Rust."));
        assert!(rendered.contains("1. T"));
    }

    #[test]
    fn render_answer_only_no_hits() {
        let result = WebSearchResult {
            hits: Vec::new(),
            answer: Some("Standalone answer.".to_string()),
        };
        assert_eq!(result.render(), "Answer: Standalone answer.");
    }
}
