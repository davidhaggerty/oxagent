import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";
import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

const path = resolve(dirname(fileURLToPath(import.meta.url)), "../styles.css");
const declarations = parseDeclarations(readFileSync(path, "utf8"));

it.each([
  ".analytics-kpis > div",
  ".usage-trend-summary > div",
  ".benchmark-task",
  ".skill-body",
])("%s uses the exact 10px radius token", (selector) => {
  expect(declarations.some((entry) =>
    entry.selectorList.includes(selector) &&
    entry.prop === "border-radius" && entry.value === "var(--radius-md)"
  )).toBe(true);
});
