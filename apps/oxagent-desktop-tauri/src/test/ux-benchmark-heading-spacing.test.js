import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";
import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

const path = resolve(dirname(fileURLToPath(import.meta.url)), "../styles.css");
const declarations = parseDeclarations(readFileSync(path, "utf8"));

it.each([
  [".benchmark-hero-main", "gap", "var(--space-8)"],
  [".benchmark-page-header", "gap", "var(--space-10)"],
  [".benchmark-page-header", "padding", "var(--space-4) var(--space-1) var(--space-2)"],
  [".benchmark-page-header h2", "margin-top", "var(--space-2)"],
])("%s uses %s: %s", (selector, prop, value) => {
  expect(declarations.some((entry) =>
    entry.selectorList.includes(selector) && entry.prop === prop && entry.value === value
  )).toBe(true);
});
