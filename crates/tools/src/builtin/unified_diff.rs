//! Unified-diff text for the patch engine's per-call evidence.
//!
//! A transcript renders a file-writing tool call as a collapsible cell. Without
//! a diff the expanded cell can only show the raw escaped arguments, so the
//! operator has to read JSON to find out what actually changed. The engine
//! already holds both sides of every mutation in memory (`PreparedMutation`),
//! so it can hand the UI the same `git diff`-shaped text the working-tree diff
//! endpoint produces — one renderer covers both.
//!
//! The consumer is the desktop's `parseDiff` (`src/lib/diff.js`), a line-prefix
//! parser that keys files off the `diff --git a/X b/Y` line: a bare
//! `--- / +++ / @@` block parses to nothing at all. The header line is therefore
//! written here rather than left to the diff library.
//!
//! Bounded by construction, and by a budget the caller derives rather than one
//! this module owns: the diff rides the tool result's `data`, which the
//! transcript's persistence layer replaces wholesale with an
//! `{storage_elided: N}` marker once the serialized payload passes
//! `memory::storage_compaction::STEP_RESULT_DATA_CHARS`. A diff that pushed
//! `data` over that line would take `changed_files` down with it — losing more
//! than it added — so `DiffBudget` is spent only out of what the rest of the
//! payload leaves. Content past `MAX_INPUT_BYTES` skips the diff entirely
//! rather than run an unbounded Myers over two large buffers.

use serde::Serialize;
use similar::TextDiff;

/// Byte cap for one file's diff, counted the way the payload counts it (see
/// `escaped_len`). Same order as the context window's tool-result bridge; a
/// real edit is a few hundred bytes, so this only bites on a whole-file rewrite
/// (and the call budget usually bites first).
const MAX_FILE_DIFF_BYTES: usize = 8_000;

/// What one entry's JSON frame costs on top of its own bytes:
/// `{"path":"…","diff":"…","truncated":false},`.
const ENTRY_ENVELOPE_BYTES: usize = 48;

/// Per-side input guard. Line diffing is O(ND) in the edit distance, so a
/// pathological pair (a full rewrite of a large file) is the one input worth
/// refusing: over this, the file is named by `changed_files` but carries no
/// diff. 128 KB is ~4k lines — an order of magnitude past any hand-written
/// edit, and still bounded work.
const MAX_INPUT_BYTES: usize = 128 * 1024;

/// Context lines kept on each side of a hunk (`git diff`'s default).
const CONTEXT_LINES: usize = 3;

/// Marker appended to a cut diff. It starts with a character no diff-prefix
/// parser claims (`+`, `-`, ` `, `@`), so a truncated block still parses as far
/// as it goes instead of being read as content.
const TRUNCATION_MARKER: &str = "... (diff truncated: ";

/// One file's unified diff, ready to serialize into a tool result's `data`.
#[derive(Debug, Serialize)]
pub(crate) struct FileDiff {
    pub path: String,
    pub diff: String,
    /// The text was cut at the per-file cap or the call budget's remainder —
    /// what follows the marker is not the whole change.
    pub truncated: bool,
}

/// One call's diffs, spending a shared byte budget across its files.
///
/// The budget is split evenly across the mutations the caller declares, rather
/// than handed out first-come: a rewrite big enough to eat the whole allowance
/// would otherwise leave every file after it undiffed, and the small edits the
/// operator cares about are as likely to be behind it as in front. A file whose
/// diff overflows its share is cut and flagged; a file with nothing to show
/// costs nothing and leaves its share to the rest.
pub(crate) struct DiffBudget {
    remaining: usize,
    files_left: usize,
}

impl DiffBudget {
    /// `allowance` is what the rest of the tool result's `data` leaves under
    /// the storage bound, and `files` the number of mutations about to be
    /// pushed. A zero allowance (a payload already at the bound) means no diffs
    /// at all, which is the pre-diff behavior rather than a broken one.
    pub(crate) fn new(allowance: usize, files: usize) -> Self {
        Self {
            remaining: allowance,
            files_left: files,
        }
    }

    /// Diff one mutation against its share of what is left. `None` once the
    /// budget is spent, or when the mutation has no readable diff (identical
    /// bytes, non-UTF-8 on either side, content past the input guard).
    pub(crate) fn push(
        &mut self,
        path: &str,
        original: Option<&[u8]>,
        replacement: Option<&[u8]>,
    ) -> Option<FileDiff> {
        // Charged before the diff is built: an entry that cannot fit is not
        // built at all.
        let entry_cost = escaped_len(path) + ENTRY_ENVELOPE_BYTES;
        let share = self.remaining / self.files_left.max(1);
        if share <= entry_cost {
            self.files_left = self.files_left.saturating_sub(1);
            return None;
        }
        let cap = MAX_FILE_DIFF_BYTES.min(share - entry_cost);
        let diff = one(path, original, replacement, cap);
        self.files_left = self.files_left.saturating_sub(1);
        let diff = diff?;
        self.remaining = self
            .remaining
            .saturating_sub(entry_cost + escaped_len(&diff.diff));
        Some(diff)
    }
}

/// Serialized length of `text` inside a JSON string — the number the storage
/// bound is measured against. Diff text is newline-heavy, so counting raw bytes
/// understates the payload by roughly one byte per line, which is exactly how a
/// budgeted diff ends up over the line it was budgeted for.
fn escaped_len(text: &str) -> usize {
    serde_json::to_string(text).map_or(text.len(), |json| json.len().saturating_sub(2))
}

/// Build the diff for one mutation, cut to `cap` bytes.
fn one(
    path: &str,
    original: Option<&[u8]>,
    replacement: Option<&[u8]>,
    cap: usize,
) -> Option<FileDiff> {
    if original.is_some_and(|bytes| bytes.len() > MAX_INPUT_BYTES)
        || replacement.is_some_and(|bytes| bytes.len() > MAX_INPUT_BYTES)
    {
        return None;
    }
    // A side that is absent is an empty file: a create diffs from nothing, a
    // delete diffs to nothing.
    let old = original.map(str::from_utf8).transpose().ok()?.unwrap_or("");
    let new = replacement
        .map(str::from_utf8)
        .transpose()
        .ok()?
        .unwrap_or("");
    if old == new {
        return None;
    }
    // `/dev/null` names the missing side so the parser can tell an added file
    // from a modified one (`--- /dev/null` → kind "added", `+++ /dev/null` →
    // "deleted"); the `a/`/`b/` prefixes are stripped by the same parser.
    let old_label = if original.is_none() {
        "/dev/null".to_string()
    } else {
        format!("a/{path}")
    };
    let new_label = if replacement.is_none() {
        "/dev/null".to_string()
    } else {
        format!("b/{path}")
    };
    let body = TextDiff::from_lines(old, new)
        .unified_diff()
        .context_radius(CONTEXT_LINES)
        .header(old_label.as_str(), new_label.as_str())
        .to_string();
    let (diff, truncated) = truncate(&format!("diff --git a/{path} b/{path}\n{body}"), cap);
    Some(FileDiff {
        path: path.to_string(),
        diff,
        truncated,
    })
}

/// Cut `text` to `max_bytes`, ending at a line boundary and marking the cut.
/// The trailing hunks are dropped rather than the middle being elided: a diff's
/// hunk headers carry the line numbers its lines are read against, so what is
/// kept stays self-consistent.
///
/// Measured in serialized bytes per line, not raw ones: the budget exists to
/// stay under a bound on the serialized payload, and a diff is mostly newlines.
fn truncate(text: &str, max_bytes: usize) -> (String, bool) {
    if escaped_len(text) <= max_bytes {
        return (text.to_string(), false);
    }
    let mut head = String::new();
    let mut spent = 0;
    for line in text.split_inclusive('\n') {
        let cost = escaped_len(line);
        if spent + cost > max_bytes {
            break;
        }
        spent += cost;
        head.push_str(line);
    }
    if head.is_empty() {
        // No whole line fits (an enormous path, or a budget smaller than one
        // line): keep a character-safe slice rather than show nothing.
        let mut cut = 0;
        for (index, ch) in text.char_indices() {
            if index >= max_bytes {
                break;
            }
            cut = index + ch.len_utf8();
        }
        head.push_str(&text[..cut]);
    }
    let omitted = text.chars().count() - head.chars().count();
    (
        format!("{head}{TRUNCATION_MARKER}{omitted} chars omitted) ...\n"),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A representative allowance: what the storage bound leaves for the
    /// diffs once `changed_files` and friends are on the payload.
    const TEST_ALLOWANCE: usize = 3_500;

    #[test]
    fn modification_carries_git_headers_and_a_hunk() {
        let diff = DiffBudget::new(TEST_ALLOWANCE, 1)
            .push(
                "src/main.rs",
                Some(b"fn main() {\n    println!(\"old\");\n}\n"),
                Some(b"fn main() {\n    println!(\"new\");\n}\n"),
            )
            .expect("a modified file has a diff");
        assert!(!diff.truncated);
        assert_eq!(diff.path, "src/main.rs");
        // Byte-exact: the desktop's parseDiff keys files off the `diff --git`
        // line and reads hunk line numbers from the `@@` header.
        assert_eq!(
            diff.diff,
            "diff --git a/src/main.rs b/src/main.rs\n\
             --- a/src/main.rs\n\
             +++ b/src/main.rs\n\
             @@ -1,3 +1,3 @@\n\
             \x20fn main() {\n\
             -    println!(\"old\");\n\
             +    println!(\"new\");\n\
             \x20}\n"
        );
    }

    #[test]
    fn creation_diffs_against_dev_null() {
        let diff = DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("docs/new.md", None, Some(b"# Title\n"))
            .expect("a created file has a diff");
        assert!(diff
            .diff
            .starts_with("diff --git a/docs/new.md b/docs/new.md\n"));
        assert!(diff.diff.contains("\n--- /dev/null\n+++ b/docs/new.md\n"));
        // Every line of the new file is an addition, numbered from 1. The
        // single-line range drops its `,1` (git's own convention, and what the
        // desktop parser's range reader expects).
        assert!(diff.diff.contains("@@ -0,0 +1 @@\n+# Title\n"));
    }

    #[test]
    fn deletion_diffs_to_dev_null() {
        // A delete op stage the replacement as None; the diff must read as the
        // file's lines being removed, not as an empty new side.
        let diff = DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("gone.txt", Some(b"line one\nline two\n"), None)
            .expect("a deleted file has a diff");
        assert!(diff.diff.contains("\n--- a/gone.txt\n+++ /dev/null\n"));
        assert!(diff.diff.contains("@@ -1,2 +0,0 @@\n"));
        assert!(diff.diff.contains("-line one\n-line two\n"));
    }

    #[test]
    fn empty_existing_file_becomes_a_pure_addition_block() {
        // `Some(&[])` is an existing empty file: not a create (no /dev/null),
        // but every line is still an addition.
        let diff = DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("empty.txt", Some(b""), Some(b"first\n"))
            .expect("writing an empty file has a diff");
        assert!(diff.diff.contains("\n--- a/empty.txt\n+++ b/empty.txt\n"));
        assert!(diff.diff.contains("@@ -0,0 +1 @@\n+first\n"));
    }

    #[test]
    fn identical_content_yields_no_diff() {
        // A no-op replace (the engine can prepare one) must not emit a
        // header-only block, which would render as a file with no changes.
        assert!(DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("same.txt", Some(b"unchanged\n"), Some(b"unchanged\n"))
            .is_none());
    }

    #[test]
    fn binary_content_yields_no_diff() {
        // Non-UTF-8 bytes have no line structure to show. The write still
        // happened and is named by changed_files; there is just no diff.
        let binary = [0xffu8, 0xfe, 0x00, 0x01];
        assert!(DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("logo.png", Some(&binary), Some(b"text now"))
            .is_none());
        assert!(DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("logo.png", Some(b"text before"), Some(&binary))
            .is_none());
    }

    #[test]
    fn oversized_input_yields_no_diff() {
        let big = vec![b'a'; MAX_INPUT_BYTES + 1];
        assert!(DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("big.rs", Some(&big), Some(b"small\n"))
            .is_none());
        assert!(DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("big.rs", Some(b"small\n"), Some(&big))
            .is_none());
    }

    #[test]
    fn long_diff_is_cut_at_a_line_boundary_and_flagged() {
        // More changed lines than the per-file cap can hold.
        let old: String = (0..400).map(|i| format!("old line {i}\n")).collect();
        let new: String = (0..400).map(|i| format!("new line {i}\n")).collect();
        let diff = DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("big.txt", Some(old.as_bytes()), Some(new.as_bytes()))
            .expect("a large edit still has a diff");
        assert!(diff.truncated);
        // The per-file cap is the smaller of the two bounds here, so the text
        // stops at it (plus the marker that replaces the rest).
        assert!(diff.diff.len() <= MAX_FILE_DIFF_BYTES + TRUNCATION_MARKER.len() + 32);
        assert!(diff.diff.contains(TRUNCATION_MARKER));
        // The cut lands after a whole line: the text before the marker ends in
        // a newline, so no half-line is left behind.
        let head = diff.diff.split(TRUNCATION_MARKER).next().unwrap();
        assert!(head.ends_with('\n'));
    }

    #[test]
    fn a_zero_allowance_emits_no_diff() {
        // The payload already carries what the storage bound allows: the diff
        // stands down rather than push `data` over the line and take
        // `changed_files` with it.
        assert!(DiffBudget::new(0, 1)
            .push("a.txt", Some(b"before\n"), Some(b"after\n"))
            .is_none());
    }

    #[test]
    fn every_file_gets_a_share_of_the_budget() {
        let mut budget = DiffBudget::new(TEST_ALLOWANCE, 3);
        let old: String = (0..400).map(|i| format!("old line {i}\n")).collect();
        let new: String = (0..400).map(|i| format!("new line {i}\n")).collect();
        // Two rewrites too big for their share are cut to it, rather than left
        // undiffed while the first one spends the whole allowance.
        let first = budget
            .push("a.txt", Some(old.as_bytes()), Some(new.as_bytes()))
            .expect("the first rewrite gets its share");
        assert!(first.truncated);
        let second = budget
            .push("b.txt", Some(old.as_bytes()), Some(new.as_bytes()))
            .expect("so does the second");
        assert!(second.truncated);
        // And the small edit behind them still shows in full.
        let small = budget
            .push("small.txt", Some(b"alpha\nbeta\n"), Some(b"alpha\nBETA\n"))
            .expect("the small edit fits what is left");
        assert!(!small.truncated);
        assert!(small.diff.contains("-beta\n+BETA\n"));

        let spent: usize = [&first, &second, &small]
            .iter()
            .map(|diff| escaped_len(&diff.path) + ENTRY_ENVELOPE_BYTES + escaped_len(&diff.diff))
            .sum();
        assert!(
            spent <= TEST_ALLOWANCE,
            "the call stayed inside its allowance: {spent}"
        );
    }

    #[test]
    fn a_one_line_edit_shows_context_not_the_whole_file() {
        // A one-line change in a long file shows context, not the whole file.
        let old: String = (0..50).map(|i| format!("line {i}\n")).collect();
        let new = old.replace("line 25\n", "line twenty-five\n");
        let diff = DiffBudget::new(TEST_ALLOWANCE, 1)
            .push("ctx.txt", Some(old.as_bytes()), Some(new.as_bytes()))
            .expect("a one-line edit has a diff");
        assert!(diff.diff.contains("-line 25\n+line twenty-five\n"));
        // 3 context lines each side + the swap.
        assert!(diff.diff.contains("@@ -23,7 +23,7 @@\n"));
        assert!(!diff.diff.contains("line 10\n"));
    }
}
