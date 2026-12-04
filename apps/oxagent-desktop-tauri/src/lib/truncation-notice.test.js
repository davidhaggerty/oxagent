// Truncation notice: the gateway's bridge marker on
// a truncated tool result is self-describing — shown/total/omitted counts and
// (when spooled) the workspace-relative spool path — but it rendered as
// unstyled prose inside the output wall, and the client's own char cap usually
// cut it away. These pins own the marker grammar exactly as
// `crates/agent/src/runner/support.rs::truncate_tool_output` writes it.

import { describe, it, expect } from "vitest";
import {
  parseTruncationMarker,
  stripTruncationMarker,
} from "./truncation-notice.js";

const marker = (counts, path) =>
  `\n... (output truncated: ${counts[0]} of ${counts[1]} chars shown, ${counts[2]} omitted${path ? `; full output saved to: ${path}` : ""}) ...\n`;

describe("parseTruncationMarker", () => {
  it("parses counts and the spool path from a spooled truncation", () => {
    // The marker helper carries both seams — the wire format is
    // `{head}\n{marker}\n{tail}` with single newlines.
    const text = `head lines${marker(["800", "699999", "699199"], ".oxagent/spool/s1/tool-abc.txt")}tail lines`;
    const parsed = parseTruncationMarker(text);
    expect(parsed).toEqual({
      shown: 800,
      total: 699999,
      omitted: 699199,
      spoolPath: ".oxagent/spool/s1/tool-abc.txt",
    });
  });

  it("parses counts without a spool pointer (a re-truncated spool read)", () => {
    const text = `head\n${marker(["64000", "90000", "26000"], null)}tail`;
    const parsed = parseTruncationMarker(text);
    expect(parsed).toEqual({
      shown: 64000,
      total: 90000,
      omitted: 26000,
      spoolPath: null,
    });
  });

  it("tolerates the read tool's paging hint after the pointer", () => {
    const text =
      "head\n... (output truncated: 800 of 699999 chars shown, 699199 omitted; full output saved to: .oxagent/spool/s1/t.txt; re-read with start_line/end_line to page the omitted middle) ...\ntail";
    const parsed = parseTruncationMarker(text);
    expect(parsed?.spoolPath).toBe(".oxagent/spool/s1/t.txt");
    expect(parsed?.omitted).toBe(699199);
  });

  it("returns null for ordinary output", () => {
    expect(parseTruncationMarker("plain command output\nexit 0")).toBeNull();
    expect(parseTruncationMarker("")).toBeNull();
  });
});

describe("stripTruncationMarker", () => {
  it("joins head and tail without the marker line or a doubled seam", () => {
    const text = `head one\nhead two${marker(["10", "100", "90"], ".oxagent/spool/s1/t.txt")}tail one\ntail two`;
    const stripped = stripTruncationMarker(text);
    expect(stripped).toBe("head one\nhead two\ntail one\ntail two");
  });

  it("leaves marker-free text untouched", () => {
    expect(stripTruncationMarker("plain\noutput")).toBe("plain\noutput");
  });
});

// The activity layer's evidence preview (live rows) carries a SECOND, simpler
// marker shape — counts only, no spool (`shared/src/activity.rs:69`).
import { parseActivityTruncationMarker, stripActivityTruncationMarker } from "./truncation-notice.js";

describe("parseActivityTruncationMarker", () => {
  it("parses the counts-only shape", () => {
    const text = "head\n... (output truncated: 3600 chars omitted) ...\ntail";
    expect(parseActivityTruncationMarker(text)).toEqual({ omitted: 3600 });
  });

  it("does not confuse the spool-marker grammar for the activity shape", () => {
    const text = "head\n... (output truncated: 800 of 699999 chars shown, 699199 omitted; full output saved to: .oxagent/spool/s1/t.txt) ...\ntail";
    expect(parseActivityTruncationMarker(text)).toBeNull();
  });

  it("returns null for ordinary output", () => {
    expect(parseActivityTruncationMarker("plain output")).toBeNull();
  });
});

describe("stripActivityTruncationMarker", () => {
  it("joins head and tail across the seam", () => {
    const text = "head one\nhead two\n... (output truncated: 3600 chars omitted) ...\ntail one";
    expect(stripActivityTruncationMarker(text)).toBe("head one\nhead two\ntail one");
  });

  it("leaves marker-free text untouched", () => {
    expect(stripActivityTruncationMarker("plain")).toBe("plain");
  });
});
