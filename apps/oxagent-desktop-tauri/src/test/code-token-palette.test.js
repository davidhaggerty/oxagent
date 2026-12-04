// The code surfaces' token palette: ONE `.hljs-*` block in styles.css colors
// every grammar's tokens, and a class that block never names inherits its
// wrapper's ink. The parser still emits the span and returns plausible HTML,
// so string-level tests stay green while an operator or a parameter list
// renders as plain body text, a substitution as the literal string around it,
// and an HTML tag name as prose — the "code reads as uniform plain text"
// report, arriving from the stylesheet rather than from the parser.
//
// This holds the stylesheet to every class the fixture matrix actually emits:
// a rule must exist, it must not resolve to the base ink, and it must land
// distinct from the base ink in every [data-code-theme] set. The matrix spans
// the grammars whose class families the app ships — code, markup, styles,
// light markup, config, shell, prose — so a class family cannot go unruled
// unnoticed. The real-engine half of the same contract is the syntax-census
// drill (`npm run drill:syntax-census`), which reads computed ink in the DOM.

import { describe, it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { highlightCode } from "../lib/markdown.js";

const CSS = readFileSync(join(__dirname, "../styles.css"), "utf8");
// Comments come out first: a rule's selector list is matched from the previous
// `{`, so a `/* … */` block above a rule would ride into its first selector and
// hide it (that is how `hljs-attr` read as unruled while it was rules'd).
const cssRules = CSS.replace(/\/\*[\s\S]*?\*\//g, "");

// One real sample per class family the registered grammars emit: keywords,
// types, parameter lists, operators, comments, numeric literals, substitutions,
// markup tag/attribute names, CSS selectors, prose markup (bullet/code/
// emphasis/strong/link), config keys, shell variables, and punctuation.
const FIXTURES = [
  [
    "swift",
    `import Foundation

struct Greeter {
    let target: String

    // greet the operator by name
    func render(_ name: String) -> String {
        let count = 42
        return "Hello, \\(name) \\(target)! \\(count)"
    }
}
`,
  ],
  [
    "javascript",
    `export function greet(target, retries) {
  // greet the operator by name
  const count = 42;
  return \`Hello, \${target}! (\${count})\`;
}
`,
  ],
  [
    "xml",
    `<!doctype html>
<html lang="en">
  <!-- greet the operator by name -->
  <section id="a" class="card"><h1>Hi&nbsp;there</h1></section>
</html>
`,
  ],
  [
    "css",
    `/* greet the operator by name */
.card:hover,
#id > .a[data-x="1"]::before {
  color: #f8f8f2;
  margin: 0 auto;
}
`,
  ],
  [
    "markdown",
    `# Greeter

- item one
- item two

\`code\` and **bold** and *em* and [link](http://example.com)

> quoted
`,
  ],
  [
    "yaml",
    `# greet the operator by name
name: greeter
count: 42
items:
  - one
  - "two"
`,
  ],
  [
    "bash",
    `#!/usr/bin/env bash
set -euo pipefail

# greet the operator by name
count=42
if [ "$count" -gt 0 ]; then
  echo "Hello, $count"
fi
`,
  ],
  [
    "json",
    `{ "name": "greeter", "count": 42, "ok": true }
`,
  ],
  [
    "kotlin",
    `// greet the operator by name
fun main() {
    val count = 42
    println("Hello, $count")
}
`,
  ],
  [
    "dart",
    `// greet the operator by name
class Greeter {
  final String name;
  Greeter(this.name);
  String render([int count = 3]) => 'Hello, $name!' * count;
}
`,
  ],
  [
    "elixir",
    `# greet the operator by name
defmodule Greeter do
  def render(name, count \\\\ 3), do: "Hello, #{name}"
end
`,
  ],
  // The interface/schema languages the registry gained — their
  // grammars must land on classes the palette already rules.
  [
    "graphql",
    `# greet the operator by name
type Greeter {
  name: String!
  count: Int = 3
}

query Render($name: String!) {
  greeter(name: $name) { name }
}
`,
  ],
  [
    "protobuf",
    `syntax = "proto3";

message Greeter {
  string name = 1;
  repeated string tags = 3;
}
`,
  ],
  [
    "objectivec",
    `#import <Foundation/Foundation.h>

@interface Greeter : NSObject
@property (nonatomic, copy) NSString *name;
@end

@implementation Greeter
- (NSString *)render:(NSInteger)count {
    return [NSString stringWithFormat:@"Hello %@", self.name];
}
@end
`,
  ],
  [
    "julia",
    `# greet the operator by name
function greet(name::String, count::Int = 3)
    return "Hello, $name!" ^ count
end
`,
  ],
  [
    "nim",
    `# greet the operator by name
type Greeter = object
  name: string
  count: int

proc render(g: Greeter): string =
  result = "Hello, " & g.name
`,
  ],
];

// The one class the token block deliberately leaves at the base ink: stock
// github-dark marks punctuation "purposely ignored" and Monokai never names it
// — punctuation is the surface's structure, not a token worth a hue.
const BASE_INK_BY_DESIGN = new Set(["punctuation"]);

/// The classes the fixture matrix emits, through the real registry.
const emittedClasses = () => {
  const found = new Set();
  for (const [lang, source] of FIXTURES) {
    for (const attr of highlightCode(source, lang).matchAll(/class="([^"]*)"/g)) {
      for (const cls of attr[1].split(/\s+/)) {
        if (cls.startsWith("hljs-")) found.add(cls.slice("hljs-".length));
      }
    }
  }
  return [...found].sort();
};

/// class name → the ink its rule declares, for rules whose selector is a bare
/// `.hljs-<name>` (a descendant selector like `.hljs-function .hljs-title`
/// styles a context, not a class, and must not answer for it).
const coloredClasses = () => {
  const map = new Map();
  for (const rule of cssRules.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    const ink = /(?:^|;)\s*color:\s*([^;]+)/.exec(rule[2]);
    if (!ink) continue;
    for (const selector of rule[1].split(",")) {
      const bare = /^\s*\.hljs-([a-z_-]+)\s*$/.exec(selector);
      if (bare) map.set(bare[1], ink[1].trim());
    }
  }
  return map;
};

const varNameOf = (declaration) => {
  const match = /^var\(--([a-z-]+)\)$/.exec(declaration);
  return match ? match[1] : null;
};

/// Every set the operator can pick, with the block that carries its palette —
/// the oxagent set is read twice, since its light twin overrides the palette.
const SET_BLOCKS = [
  ...cssRules.matchAll(/\[(?:(data-theme="light")\])?\[?data-code-theme="([a-z-]+)"\]\s*\{([^}]*)\}/g),
].map(([, light, id, body]) => ({ set: `${id}${light ? "-light" : ""}`, body }));

/// A set's resolved value for one custom property, or null when the set does
/// not carry it as a literal hex (the accent-driven slots).
const hexIn = (body, name) => {
  const match = new RegExp(`--${name}:\\s*(#[0-9a-fA-F]{6})`).exec(body);
  return match ? match[1].toLowerCase() : null;
};

describe("code token palette", () => {
  const emitted = emittedClasses();
  const colored = coloredClasses();

  it("the fixture matrix emits the token families this contract is about", () => {
    for (const cls of [
      "keyword", "type", "params", "operator", "comment", "number", "string", "subst",
      "name", "tag", "attribute",
      "selector-class", "selector-id", "selector-attr", "selector-pseudo",
      "bullet", "code", "emphasis", "strong", "link",
      "variable", "function", "class", "symbol", "punctuation",
    ]) {
      expect(emitted, `the matrix no longer emits hljs-${cls}`).toContain(cls);
    }
  });

  it("every emitted token class carries a rule", () => {
    expect(emitted.filter((cls) => !colored.has(cls) && !BASE_INK_BY_DESIGN.has(cls))).toEqual([]);
  });

  it("only punctuation is left at the base ink by design", () => {
    const atBaseInk = emitted.filter(
      (cls) => !colored.has(cls) || colored.get(cls) === "var(--code-base)",
    );
    expect([...new Set(atBaseInk)].sort()).toEqual([...BASE_INK_BY_DESIGN].sort());
  });

  it("every emitted class reads distinct from the base ink in every code theme", () => {
    expect(SET_BLOCKS).toHaveLength(8);
    const violations = [];
    const dynamic = [];
    for (const { set, body } of SET_BLOCKS) {
      const base = hexIn(body, "code-base");
      expect(base, `the ${set} set carries no --code-base`).not.toBeNull();
      for (const cls of emitted) {
        if (BASE_INK_BY_DESIGN.has(cls)) continue;
        const ink = colored.get(cls);
        const variable = varNameOf(ink);
        expect(variable, `${set}: .hljs-${cls} declares '${ink}'`).not.toBeNull();
        const hex = hexIn(body, variable);
        if (!hex) {
          dynamic.push(`${set}:${cls}→var(--${variable})`);
          continue;
        }
        if (hex === base) violations.push(`${set}: .hljs-${cls} → ${hex} == base ${base}`);
      }
    }
    expect(violations).toEqual([]);
    // Only the accent-driven primary slot may defer to a layer this test does
    // not resolve (the oxagent set derives --code-keyword from the accent); a
    // new dynamic entry means a class lost its literal ink in some set.
    expect([...new Set(dynamic.map((entry) => entry.split("→")[1]))]).toEqual(["var(--code-keyword)"]);
  });

  it("the names family carries its own ink, not the bindings family's", () => {
    // Twelve classes shared one slot, so a CSS selector read like a
    // parameter and a config key like a function name. The names family (attr,
    // attribute, symbol, link, selector-class/id) now has its own slot; a set
    // that points it back at the bindings ink, the title ink, or the body ink
    // defeats the split and reads as a regression here.
    for (const { set, body } of SET_BLOCKS) {
      const symbol = hexIn(body, "code-symbol");
      expect(symbol, `${set} declares no --code-symbol`).toBeTruthy();
      for (const other of ["code-attr", "code-title", "code-base"]) {
        expect(symbol, `${set}: --code-symbol vs --${other}`).not.toBe(hexIn(body, other));
      }
    }
  });

  it("each set's token slots stay pairwise distinct, save the recorded stock collisions", () => {
    // (S3): slot-level distinctness is the actual legibility contract.
    // Two DIFFERENT families sharing one ink reads as one family — a parameter
    // list reading like a variable, a decorator like a comment, an attribute
    // name like a function name. A set may hold a colliding pair only through
    // STOCK_COLLISIONS, whose every entry names the upstream grouping (or the
    // documented differentiation channel) that licenses it.
    const SLOTS = [
      "keyword", "type", "string", "attr", "symbol", "number",
      "comment", "title", "variable", "meta",
    ];
    const STOCK_COLLISIONS = [
      { set: "github-dark", a: "number", b: "symbol", why: "upstream groups attr/literal/meta/number/operator/variable on one constant blue; symbol keeps that grouping" },
      { set: "github-dark", a: "type", b: "variable", why: "upstream renders type on the keyword red; this sheet mirrors it on the orange both families share" },
      { set: "github-dark", a: "comment", b: "meta", why: "GitHub's six-hue palette is fully spoken for; meta rides the comment grey" },
      { set: "github-light", a: "number", b: "symbol", why: "same upstream constant-blue grouping as github-dark" },
      { set: "github-light", a: "comment", b: "meta", why: "meta rides the comment grey — no spare GitHub hue" },
      { set: "one-dark", a: "number", b: "symbol", why: "upstream groups attr/variable/type/selector-*/number on one orange; symbol joins it" },
      { set: "one-dark", a: "title", b: "meta", why: "upstream groups symbol/bullet/link/meta/selector-id/title on one blue" },
      { set: "dracula", a: "attr", b: "title", why: "upstream dracula renders attribute names and function names in the same green" },
      { set: "dracula", a: "attr", b: "variable", why: "upstream dracula renders variables in the function green too; every dracula hue is spoken for" },
      { set: "dracula", a: "title", b: "variable", why: "same upstream green grouping as attr" },
      { set: "dracula", a: "number", b: "symbol", why: "upstream dracula keeps symbols on the number purple" },
      { set: "nord", a: "keyword", b: "symbol", why: "upstream nord renders keywords and symbols on the same nord9 blue" },
      { set: "solarized-light", a: "title", b: "variable", why: "upstream solarized renders functions and variables on the same blue" },
      { set: "oxagent", a: "attr", b: "title", why: "stock Monokai titles are the params green; the 600 weight channel separates them (token rules block)" },
      { set: "oxagent-light", a: "attr", b: "title", why: "light twin of the stock-Monokai title grouping; the weight channel separates" },
    ];
    const sets = new Map(SET_BLOCKS.map(({ set, body }) => [set, body]));
    const collides = (set, a, b) => STOCK_COLLISIONS.some(
      (r) => r.set === set && ((r.a === a && r.b === b) || (r.a === b && r.b === a)),
    );
    const violations = [];
    for (const [set, body] of sets) {
      const hexes = new Map();
      for (const slot of SLOTS) {
        const hex = hexIn(body, `code-${slot}`);
        if (slot !== "keyword") {
          expect(hex, `${set}: --code-${slot} is not a literal hex`).not.toBeNull();
        }
        hexes.set(slot, hex);
      }
      for (let i = 0; i < SLOTS.length; i++) {
        for (let j = i + 1; j < SLOTS.length; j++) {
          const a = SLOTS[i];
          const b = SLOTS[j];
          // The accent-driven keyword slot (oxagent sets) resolves per accent —
          // theme.test.js measures it; the fixed-hex pairs carry this contract.
          if (hexes.get(a) === null || hexes.get(b) === null) continue;
          if (hexes.get(a) === hexes.get(b) && !collides(set, a, b)) {
            violations.push(`${set}: --code-${a} == --code-${b} (${hexes.get(a)})`);
          }
        }
      }
    }
    expect(violations).toEqual([]);
    // Every table entry must still name a live collision: an entry whose pair
    // now differs is a stale rationale, and the table is the only place the
    // exception is written down.
    const stale = [];
    for (const { set, a, b } of STOCK_COLLISIONS) {
      const body = sets.get(set);
      if (!body) { stale.push(`${set}: set gone`); continue; }
      if (hexIn(body, `code-${a}`) !== hexIn(body, `code-${b}`)) stale.push(`${set}: --code-${a} != --code-${b}`);
    }
    expect(stale).toEqual([]);
  });
});

describe("ANSI tool-output palette", () => {
  // The ANSI block is the transcript's second fixed palette: `src/lib/ansi.js`
  // emits `ansi-*` spans inside `.tc-output.tc-ansi`, and styles.css rules
  // them with literal hexes (theme-independent by design — the census never
  // walks this surface, so this string-tier contract is the coverage proof;
  // ansi.test.js owns the emission side, this file the stylesheet side).
  const ANSI_BLOCK = "tc-output.tc-ansi";
  const FG_CLASSES = [
    "ansi-fg-black", "ansi-fg-red", "ansi-fg-green", "ansi-fg-yellow",
    "ansi-fg-blue", "ansi-fg-magenta", "ansi-fg-cyan", "ansi-fg-white",
    "ansi-fg-bright-black", "ansi-fg-bright-red", "ansi-fg-bright-green",
    "ansi-fg-bright-yellow", "ansi-fg-bright-blue", "ansi-fg-bright-magenta",
    "ansi-fg-bright-cyan", "ansi-fg-bright-white",
  ];
  const BG_CLASSES = FG_CLASSES.map((cls) => cls.replace("ansi-fg-", "ansi-bg-"));

  const ansiRules = (property) => {
    const map = new Map();
    for (const rule of cssRules.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
      const value = new RegExp(`(?:^|;)\\s*${property}:\\s*([^;]+)`).exec(rule[2]);
      if (!value) continue;
      for (const selector of rule[1].split(",")) {
        const bare = new RegExp(`^\\s*\\.${ANSI_BLOCK} \\.(ansi-[a-z-]+)\\s*$`).exec(selector);
        if (bare) map.set(bare[1], value[1].trim());
      }
    }
    return map;
  };
  const distinctnessViolations = (map, label) => {
    const seen = new Map();
    const violations = [];
    for (const [cls, value] of map) {
      if (seen.has(value)) violations.push(`${label}: ${cls} shares ${seen.get(value)}'s ink (${value})`);
      else seen.set(value, cls);
    }
    return violations;
  };

  it("every SGR family the renderer emits carries a rule — 16 foregrounds, 16 backgrounds", () => {
    const fg = ansiRules("color");
    const bg = ansiRules("background");
    expect(FG_CLASSES.filter((cls) => !fg.has(cls))).toEqual([]);
    expect(BG_CLASSES.filter((cls) => !bg.has(cls))).toEqual([]);
  });

  it("foreground inks stay pairwise distinct — no two SGR colors read as one", () => {
    const fg = ansiRules("color");
    expect(distinctnessViolations(fg, "fg")).toEqual([]);
  });

  it("background inks stay pairwise distinct — a bright variant never collapses into its sibling", () => {
    const bg = ansiRules("background");
    expect(distinctnessViolations(bg, "bg")).toEqual([]);
  });
});
