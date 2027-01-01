import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";
import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

const path = resolve(dirname(fileURLToPath(import.meta.url)), "../styles.css");
const declarations = parseDeclarations(readFileSync(path, "utf8"));

it.each([
  [".compare-panel", "transition", "transform var(--dur-fast) var(--ease-std), box-shadow var(--dur-fast) var(--ease-std), border-color var(--dur-fast) var(--ease-std)"],
  [".compare-panel-btn", "transition", "background var(--dur-fast) var(--ease-std), border-color var(--dur-fast) var(--ease-std)"],
])("%s uses %s: %s", (selector, prop, value) => {
  expect(declarations.some((entry) =>
    entry.selectorList.includes(selector) && entry.prop === prop && entry.value === value
  )).toBe(true);
});
