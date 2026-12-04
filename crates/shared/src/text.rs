//! Small shared text-processing helpers used by the agent context builder
//! and the gateway briefing renderer. Kept here so the two surfaces cannot
//! drift apart.

/// Lowercase, trim, collapse internal whitespace, and strip punctuation so two
/// strings can be compared by their word content rather than surface form.
pub fn normalize(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .filter(|ch| ch.is_alphanumeric() || ch.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The `reasoning_content` text the chat_completions adapter sends for a
/// replayed assistant turn whose reasoning was never recorded. A thinking-mode
/// endpoint validates that the field is present, not what it says, so the text
/// only has to explain why it is empty.
pub const REASONING_BACK_PLACEHOLDER: &str = "(no reasoning content was recorded for this turn)";

/// Whether `text` is [`REASONING_BACK_PLACEHOLDER`] or a model's echo of it.
///
/// A thinking-mode model that reads the placeholder in its own history tends to
/// answer with that sentence as its reasoning — shortened, re-punctuated, or
/// with words run together ("forthis turn"). An echo is not reasoning: it must
/// never reach the transcript, the trajectory, or the next request, where
/// re-feeding it teaches the model the phrase and crowds out real thinking.
/// The length window keeps ordinary prose that merely mentions the words from
/// matching.
pub fn is_reasoning_placeholder(text: &str) -> bool {
    let normalized = normalize(text);
    if normalized.chars().count() > 120 || !normalized.starts_with("no reasoning content") {
        return false;
    }
    normalized.ends_with("turn") || normalized.ends_with("tool call")
}

/// Tokenize `value` into normalized words at least `min_len` bytes long.
pub fn tokenize(value: &str, min_len: usize) -> Vec<String> {
    normalize(value)
        .split_whitespace()
        .filter(|token| token.len() >= min_len)
        .map(ToString::to_string)
        .collect()
}

/// Collapse whitespace and truncate to at most `max_chars` characters, appending
/// "..." when truncation occurs. Characters are counted (not bytes) so the cut
/// never splits a multi-byte grapheme boundary mid-character.
pub fn compact(value: &str, max_chars: usize) -> String {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.chars().count() <= max_chars {
        value
    } else {
        let mut truncated = value.chars().take(max_chars).collect::<String>();
        truncated.push_str("...");
        truncated
    }
}

/// Truncate to at most `max_chars` characters without collapsing whitespace,
/// appending "…" when truncation occurs. Markdown and other structured goal
/// text must survive injection verbatim — collapsing mangles it — so the
/// objective render path uses this instead of [`compact`].
pub fn ellipsize(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut truncated: String = value.chars().take(max_chars).collect();
    truncated.push('…');
    truncated
}

/// Budget the elision marker may claim from `max_chars`: a fifth of the cap,
/// never more than [`ELISION_MARKER_MAX_CHARS`], so a generous cap still
/// leaves room for content.
const ELISION_MARKER_MAX_CHARS: usize = 240;

/// The narrowest marker that can still name one section honestly: the prefix,
/// one heading, and the char-count tail. Below it the marker reports a tally.
const MIN_NAMING_MARKER_CHARS: usize = 70;

/// The outcome of a [`compact_structured`] call: what was kept, what was
/// dropped, and which headings the dropped content belonged to. The numbers
/// let the surfaces that own a memory file report retention instead of
/// implying that everything stored is what the model reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredCompaction {
    /// The retained text: line structure intact, budget-fitted, ending with
    /// an elision marker whenever anything was dropped.
    pub text: String,
    /// Characters that did not fit the budget.
    pub elided_chars: usize,
    /// Headings whose content was elided, in source order.
    pub elided_headings: Vec<String>,
    /// True when everything fit, so no marker was appended.
    pub complete: bool,
}

/// Fit structured Markdown to `max_chars` **without flattening it**: whole
/// lines are the unit, so headings, bullets, and fenced code survive injection
/// and the model reads the document the operator wrote. When the content does
/// not fit, the tail is dropped and a self-describing marker names the
/// sections that fell past the budget.
///
/// [`compact`] is the lossy counterpart: it collapses every newline, so a
/// bullet list arrives as one paragraph and a heading index becomes
/// unreadable text. This is the compactor for structured sources.
pub fn compact_structured(value: &str, max_chars: usize) -> StructuredCompaction {
    let source = value.trim();
    if source.chars().count() <= max_chars {
        return StructuredCompaction {
            text: source.to_string(),
            elided_chars: 0,
            elided_headings: Vec::new(),
            complete: true,
        };
    }

    let marker_budget = (max_chars / 5).min(ELISION_MARKER_MAX_CHARS);
    let content_budget = max_chars.saturating_sub(marker_budget).max(1);

    let mut kept: Vec<&str> = Vec::new();
    let mut owned_first: Option<String> = None;
    let mut used_chars = 0usize;
    let mut elided_chars = 0usize;
    let mut elided_headings: Vec<String> = Vec::new();
    let mut current_heading: Option<String> = None;
    let mut first_line: Option<&str> = None;
    for line in source.lines() {
        if first_line.is_none() {
            first_line = Some(line);
        }
        let heading = heading_name(line);
        let line_cost = line.chars().count() + 1;
        if used_chars + line_cost > content_budget {
            elided_chars += line_cost;
            if let Some(name) = heading {
                current_heading = Some(name);
            }
            // A heading that stayed while its body did not is still an
            // incomplete section: name it, or the marker under-reports what
            // the model cannot see.
            if let Some(name) = current_heading.as_ref() {
                record_heading(&mut elided_headings, name);
            }
            continue;
        }
        used_chars += line_cost;
        if let Some(name) = heading {
            current_heading = Some(name);
        }
        kept.push(line);
    }

    // A single line longer than the whole budget still deserves representation.
    if kept.is_empty() {
        if let Some(line) = first_line {
            owned_first = Some(ellipsize_ref(line, content_budget));
        }
    }
    drop_sections_whose_body_elided(&mut kept, &mut elided_headings);

    let marker = elision_marker(elided_chars, &elided_headings, marker_budget);
    let mut text = kept.join("\n");
    if let Some(first) = owned_first.as_deref() {
        text = first.to_string();
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(&marker);
    StructuredCompaction {
        text,
        elided_chars,
        elided_headings,
        complete: false,
    }
}

/// The trailing marker: which sections fell past the budget, then how much
/// content that was. The section names come first because they are the
/// actionable half — a reader can go trim exactly those — while the char
/// count is a last resort once the names exceed the room left. Sized to
/// `marker_budget` so the marker can never evict kept content.
fn elision_marker(elided_chars: usize, headings: &[String], marker_budget: usize) -> String {
    let count_clause = format!("{elided_chars} chars elided");
    if headings.is_empty() {
        return chars_take(&format!("… [{count_clause}]"), marker_budget);
    }
    // Below this width the long form cannot name even one section honestly, so
    // the count and the section tally carry the whole message.
    if marker_budget < MIN_NAMING_MARKER_CHARS {
        return chars_take(
            &format!("… [{count_clause} in {} sections]", headings.len()),
            marker_budget,
        );
    }

    let mut marker = String::from("… [sections past the budget: ");
    let mut used = marker.chars().count();
    let mut named = 0usize;
    let mut unnamed = 0usize;
    for heading in headings {
        let separator_cost = if named == 0 { 0 } else { 2 };
        let item_cost = separator_cost + heading.chars().count();
        if used + item_cost + count_clause.chars().count() + 3 > marker_budget {
            unnamed += 1;
            continue;
        }
        if named > 0 {
            marker.push_str(", ");
        }
        marker.push_str(heading);
        used += item_cost;
        named += 1;
    }
    if unnamed > 0 {
        marker.push_str(", …");
        used += 3;
    }
    marker.push_str(" (");
    used += 2;
    marker.push_str(&count_clause);
    used += count_clause.chars().count();
    marker.push_str(")]");
    used += 2;
    chars_take(&marker, marker_budget.max(used))
}

/// Drop a retained heading whose entire body was elided. A heading with
/// nothing under it reads as a section the operator wrote but said nothing in,
/// and it sits above the elision marker implying the reader has that section
/// when it does not. The name moves to the elided list so the report is
/// unchanged in substance.
fn drop_sections_whose_body_elided(kept: &mut Vec<&str>, elided_headings: &mut Vec<String>) {
    let mut index = 0usize;
    while index < kept.len() {
        let Some(name) = heading_name(kept[index]) else {
            index += 1;
            continue;
        };
        let end = kept[index + 1..]
            .iter()
            .position(|line| heading_name(line).is_some())
            .map_or(kept.len(), |offset| index + 1 + offset);
        let body_present = kept[index + 1..end]
            .iter()
            .any(|line| !line.trim().is_empty());
        if body_present {
            index = end;
            continue;
        }
        kept.drain(index..end);
        record_heading(elided_headings, &name);
    }
}

/// The heading text of a Markdown line, or `None` when it is not a heading.
fn heading_name(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('#') {
        return None;
    }
    let name = trimmed.trim_start_matches('#').trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Append `name` unless the section is already reported. A section
/// contributes its name once however the budget cut it: the drop pass and the
/// budget pass can each reach the same heading, and the marker names sections,
/// not occurrences.
fn record_heading(headings: &mut Vec<String>, name: &str) {
    if !headings.iter().any(|existing| existing == name) {
        headings.push(name.to_owned());
    }
}

/// Take at most `max_chars` characters without splitting a grapheme. Callers
/// own any ellipsis.
fn chars_take(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

/// [`ellipsize`] for a borrowed line, which avoids allocating the whole
/// string before cutting it.
fn ellipsize_ref(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        return value.to_string();
    }
    let mut truncated: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

/// True when a line is a `compact_structured` elision marker, so an index
/// builder skips the report instead of promoting it to a headline.
pub fn is_elision_marker_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with('…') && trimmed.ends_with(']')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_strips_punctuation_and_case() {
        assert_eq!(normalize("  Hello, WORLD!  "), "hello world");
    }

    #[test]
    fn tokenize_filters_short_tokens() {
        assert_eq!(tokenize("a big Cat", 2), vec!["big", "cat"]);
    }

    #[test]
    fn compact_truncates_with_ellipsis() {
        assert_eq!(compact("alpha beta gamma", 10), "alpha beta...");
    }

    #[test]
    fn compact_preserves_short_text() {
        assert_eq!(compact("short", 10), "short");
    }

    #[test]
    fn ellipsize_keeps_whitespace_and_markdown() {
        assert_eq!(ellipsize("# Title\n\n- a\n- b", 100), "# Title\n\n- a\n- b");
        let cut = ellipsize("# a very long markdown heading that keeps going", 10);
        assert!(cut.ends_with('…'));
        assert!(cut.starts_with("# a very l"));
        assert_eq!(cut.chars().count(), 11);
    }

    #[test]
    fn structured_passes_short_text_through_verbatim() {
        let source = "# Title\n\n- alpha\n- beta";
        let result = compact_structured(source, 100);
        assert!(result.complete);
        assert_eq!(result.text, source);
        assert_eq!(result.elided_chars, 0);
        assert!(result.elided_headings.is_empty());
    }

    #[test]
    fn structured_keeps_line_structure_under_budget() {
        let source = "# One\n\n- alpha\n- beta\n\n## Two\n\n- gamma";
        let result = compact_structured(source, 2_000);
        assert!(result.complete);
        assert!(result.text.contains("## Two"));
        assert!(result.text.contains("\n- gamma"));
        assert_eq!(
            result.text.matches('\n').count(),
            source.matches('\n').count()
        );
    }

    #[test]
    fn structured_elides_the_tail_and_names_the_headings() {
        let source = "# Kept\n\n- alpha\n\n## Dropped One\n\n- beta\n\n## Dropped Two\n\n- gamma";
        let result = compact_structured(source, 40);
        assert!(!result.complete);
        assert!(result.text.contains("# Kept"));
        assert!(result.text.contains("- alpha"));
        assert!(!result.text.contains("gamma"));
        assert!(result.elided_chars > 0);
        assert_eq!(
            result.elided_headings,
            vec!["Dropped One".to_owned(), "Dropped Two".to_owned()]
        );
    }

    /// A document comfortably past the 2,000-char injection budget, so a
    /// compaction at that budget always has a tail to elide.
    fn overflowing_sections(count: usize) -> String {
        (0..count)
            .map(|index| {
                format!(
                    "## Section {index}\n- bullet {index} carrying a sentence of filler \
                     prose so the document overflows any realistic injection budget\n"
                )
            })
            .collect()
    }

    #[test]
    fn structured_closes_with_an_elision_marker() {
        let result = compact_structured(&overflowing_sections(40), 2_000);
        assert!(!result.complete);
        assert!(result.elided_chars > 0);
        let marker = result
            .text
            .lines()
            .next_back()
            .expect("a truncated compaction always keeps a marker line");
        assert!(is_elision_marker_line(marker), "marker line was {marker:?}");
        assert!(
            marker.contains("sections past the budget"),
            "marker was {marker:?}"
        );
        assert!(marker.contains("chars elided"), "marker was {marker:?}");
        // Elision is a contiguous tail: whatever fits stays, and every
        // heading from the first dropped one onward is named for the reader.
        assert_eq!(
            result.elided_headings.first().map(String::as_str),
            Some("Section 14")
        );
        assert_eq!(
            result.elided_headings.last().map(String::as_str),
            Some("Section 39")
        );
        assert!(result.text.contains("Section 13"), "kept prefix vanished");
    }

    #[test]
    fn structured_reports_a_tally_when_the_budget_cannot_name_sections() {
        let result = compact_structured(&overflowing_sections(40), 200);
        let marker = result
            .text
            .lines()
            .next_back()
            .expect("a truncated compaction always keeps a marker line");
        assert!(is_elision_marker_line(marker), "marker line was {marker:?}");
        assert!(
            marker.contains("chars elided in") && marker.contains("sections]"),
            "a narrow budget must report a tally, not a truncated name: {marker:?}"
        );
    }

    #[test]
    fn structured_never_exceeds_the_budget() {
        let source: String = (0..60)
            .map(|index| format!("## Section {index}\n- bullet {index}\n"))
            .collect();
        for budget in [60_usize, 120, 240, 400, 800, 1_600, 2_000] {
            let result = compact_structured(&source, budget);
            assert!(
                result.text.chars().count() <= budget,
                "budget {budget} exceeded by {} chars",
                result.text.chars().count()
            );
        }
    }

    #[test]
    fn structured_keeps_short_lines_after_an_oversized_one() {
        let source = format!("- {}\n- short", "x".repeat(500));
        let result = compact_structured(&source, 80);
        assert!(!result.complete);
        assert!(result.text.contains("short"));
    }

    #[test]
    fn elision_marker_lines_are_recognized() {
        assert!(is_elision_marker_line("… [10 chars elided]"));
        assert!(is_elision_marker_line(
            "  … [10 chars elided — Some Heading]"
        ));
        assert!(!is_elision_marker_line("- … keep going"));
        assert!(!is_elision_marker_line("… a plain ellipsis"));
    }

    #[test]
    fn reasoning_placeholder_matches_itself_and_its_echoes() {
        assert!(is_reasoning_placeholder(REASONING_BACK_PLACEHOLDER));
        // Echoes observed in persisted history: shortened wording, dropped
        // spaces, and the tool-call variant all count as the same placeholder.
        for echo in [
            "(no reasoning content for this turn)",
            "(no reasoning content wasrecorded forthis turn)",
            "(no reasoning content was returned for this turn)",
            "(no reasoning content was recorded for this skipped turn)",
            "(no reasoning content was recorded for this tool call)",
        ] {
            assert!(is_reasoning_placeholder(echo), "echo not matched: {echo}");
        }
    }

    #[test]
    fn reasoning_placeholder_leaves_real_reasoning_alone() {
        assert!(!is_reasoning_placeholder(""));
        assert!(!is_reasoning_placeholder(
            "The failing assertion is in the row mapper, so start there."
        ));
        // Opening phrase plus a long body is reasoning that mentions the words,
        // not the placeholder — the length window keeps it.
        let long = format!(
            "No reasoning content was recorded for this turn {}",
            "and the transcript keeps whatever the provider actually sent ".repeat(3)
        );
        assert!(!is_reasoning_placeholder(&long));
    }
}
