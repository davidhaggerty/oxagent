// The two halves of file-language plumbing have to agree, and nothing else
// checks that they do.
//
// The gateway's explorer answers each file with a language identifier
// (`crates/gateway/src/http/project_explorer.rs::detect_language`); the
// frontend turns that identifier into a grammar (`lib/markdown.js`'s alias map
// + registry) and colors the file. An identifier the frontend cannot resolve
// renders as escaped plain text — a monochrome file under a badge that claims
// a language, which is exactly the operator's "code reads as uniform plain
// Text" report.
//
// This test reads the explorer's own answers out of the Rust source rather than
// mirroring them, so adding a table entry for a language the app does not ship
// fails here instead of shipping a promise the viewer cannot keep.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import hljs from "highlight.js/lib/core";
import { highlightCode, resolveLanguageForHighlight } from "../lib/markdown.js";

const EXPLORER = join(__dirname, "../../../../crates/gateway/src/http/project_explorer.rs");

/// Identifiers the explorer may answer with that carry no grammar ON PURPOSE,
/// each with the reason. Anything else must resolve.
const NO_GRAMMAR_BY_DESIGN = new Map([
  ["text", "the fallback: the viewer escapes what it cannot color"],
  ["zig", "highlight.js v11 ships no zig grammar; the badge still names the file"],
]);

/// Every identifier `detect_language` can answer with — read from the function
/// body (match arms plus the early `return …` name-based answers).
const explorerIdentifiers = () => {
  const source = readFileSync(EXPLORER, "utf8");
  const start = source.indexOf("fn detect_language");
  expect(start, "detect_language moved — re-anchor this guard").toBeGreaterThan(-1);
  const body = source.slice(start, source.indexOf("\n}\n", start));
  const identifiers = new Set(
    [...body.matchAll(/=>\s*"([a-z0-9]+)"/g)].map((match) => match[1]),
  );
  for (const match of body.matchAll(/return\s+"([a-z0-9]+)"\.to_string\(\)/g)) {
    identifiers.add(match[1]);
  }
  return identifiers;
};

// One sample per family the table newly claims, so the guard proves the
// extension colors rather than only that a name exists.
const SAMPLES = {
  xml: `<section id="a" class="card">x</section>\n`,
  ini: `[section]\nkey = value\n`,
  makefile: `all: main.o\n\tcc -o main main.o\n`,
  dockerfile: `FROM node:20\nRUN npm ci\n`,
  diff: `--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n`,
  // answered as `toml` by the table, resolved through the alias map
  toml: `[package]\nname = "oxagent"\n`,
  // The interface/schema languages the registry gained
  graphql: `type Greeter {\n  name: String!\n  count: Int = 3\n}\n`,
  protobuf: `syntax = "proto3";\n\nmessage Greeter {\n  string name = 1;\n}\n`,
  objectivec: `@interface Greeter : NSObject\n@property (nonatomic, copy) NSString *name;\n@end\n`,
  julia: `function greet(name::String)\n    return "Hello, " * name\nend\n`,
  nim: `type Greeter = object\n  name: string\n`,
};

describe("file-language plumbing (gateway table ↔ frontend registry)", () => {
  it("every identifier the explorer answers resolves to a grammar the app ships", () => {
    const identifiers = explorerIdentifiers();
    expect(identifiers.size).toBeGreaterThan(20);
    const unresolved = [...identifiers]
      .filter((id) => !NO_GRAMMAR_BY_DESIGN.has(id))
      .filter((id) => !hljs.getLanguage(resolveLanguageForHighlight(id)));
    expect(unresolved.map((id) => `${id} → ${resolveLanguageForHighlight(id)}`)).toEqual([]);
  });

  it("each family the table claims emits its own tokens", () => {
    for (const [identifier, sample] of Object.entries(SAMPLES)) {
      const resolved = resolveLanguageForHighlight(identifier);
      const html = highlightCode(sample, resolved);
      expect(html, `${identifier} (→ ${resolved}) produced no token spans`).toContain('class="hljs-');
    }
  });
});
