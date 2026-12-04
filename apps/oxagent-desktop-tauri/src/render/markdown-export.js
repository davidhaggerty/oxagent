// Markdown transcript export: renders the session's
// history as a human-readable Markdown document, client-side, for the thread
// overflow menu's "Export Thread as Markdown…" item. The JSON export keeps
// the lossless machine form; this one is for reading, pasting into notes, or
// attaching to a report.
//
// The renderer is pure (history + options → string) so the format is
// unit-testable without a gateway round trip.

import { chatTimeText } from "../state.js";

function roleLabel(role) {
  switch (String(role || "").toLowerCase()) {
    case "user": return "user";
    case "assistant": return "assistant";
    case "tool": return "tool";
    default: return String(role || "message");
  }
}

function escapeMarkdown(text) {
  // Fenced blocks keep the content verbatim; leading-`#` lines and `>`
  // quotes would otherwise be re-interpreted by the reader.
  return `\`\`\`\n${String(text).replace(/```/g, "\\`\\`\\`")}\n\`\`\``;
}

/// Render `history` (the same message array `state.history` holds) as one
/// Markdown document: a title heading + export line, then one section per
/// message — `### <role> — <time>` with the content in a fenced block.
/// Tool messages render as blockquotes with the tool name. Reasoning traces
/// and internal metadata are deliberately excluded (the export is for
/// reading, not forensics).
export function transcriptToMarkdown(history, { title = "Session", exportedAt = new Date(), messageRatings = [] } = {}) {
  const messages = Array.isArray(history) ? history : [];
  const lines = [
    `# ${String(title).replace(/\n/g, " ")}`,
    `_Exported ${exportedAt.toISOString()} · ${messages.length} messages_`,
    "",
  ];
  for (const message of messages) {
    const role = roleLabel(message.role);
    const when = message.timestamp ? chatTimeText(message.timestamp) : "";
    const stamp = when ? ` — ${when}` : "";
    if (role === "tool") {
      const toolName = message.tool_results?.[0]?.tool_name
        || message.tool_results?.[0]?.name
        || "tool";
      const output = String(message.content ?? "").trim();
      lines.push(`> **${toolName}**${output ? `\n>\n${output.split("\n").map((l) => `> ${l}`).join("\n")}` : ""}`);
      lines.push("");
      continue;
    }
    lines.push(`### ${role}${stamp}`);
    const content = String(message.content ?? "").trim();
    lines.push(content ? escapeMarkdown(content) : "_(no text)_");
    const attachments = (message.attachments || []).map((a) => a.name || a.path || a).filter(Boolean);
    if (attachments.length) {
      lines.push(`_attachments: ${attachments.join(", ")}_`);
    }
    lines.push("");
  }
  // Message-ratings appendix (card 54): the operator's per-message ratings
  // ride the markdown export so a shared document keeps its annotations.
  // Words, not glyphs — the export is a plain-text document, so it stays
  // readable in any editor/renderer.
  const ratings = (messageRatings || []).filter((r) => r && r.rating);
  if (ratings.length) {
    lines.push("");
    lines.push("## Feedback");
    for (const rating of ratings) {
      const word = rating.rating === "positive" ? "helpful" : "not helpful";
      const message = messages.find((m) => Number(m.id) === Number(rating.message_id));
      const snippet = String(message?.content || "").trim().split(/\s+/).slice(0, 8).join(" ");
      const note = rating.note ? ` — ${String(rating.note)}` : "";
      lines.push(`- (${word}) ${snippet || `message ${rating.message_id}`}${note}`);
    }
  }
  return lines.join("\n");
}
