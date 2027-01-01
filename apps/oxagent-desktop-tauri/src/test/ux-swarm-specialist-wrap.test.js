import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, it } from "vitest";
import { parseDeclarations } from "../../scripts/ui-metrics-census.mjs";

const path = resolve(dirname(fileURLToPath(import.meta.url)), "../styles.css");
const declarations = parseDeclarations(readFileSync(path, "utf8"));

it("lets long specialist names wrap inside the child row", () => {
  expect(declarations.some((entry) =>
    entry.selectorList.includes(".swarm-child-specialist") &&
    entry.prop === "overflow-wrap" && entry.value === "anywhere"
  )).toBe(true);
});
