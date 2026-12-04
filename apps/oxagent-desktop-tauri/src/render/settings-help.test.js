import { afterEach, describe, expect, it } from "vitest";
import { state } from "../test/_harness.js";
import { settingsModal } from "./providers.js";
import { closeModal } from "./_internal.js";

const originals = [
  "Refresh intervals are seconds (minimum 5); samples is the default executions per task cell when a run sets none. Cells in parallel is how many of a run's task cells execute at once — 1 is strictly sequential, and a run stamps the value it used because parallel cells contend for CPU and provider capacity, which moves wall-clock metrics without moving token counts.",
  "What every run is told before it starts. Turning a switch off takes effect on the next run — the file or map itself is never deleted. Check the context pill for what each one is currently costing you.",
  "How the loop keeps a long run inside the model's context window — every value here is yours to move. A run that fires hundreds of small tool calls cannot balloon the wire past the window; these set how early the tiers act and how often recovery retries.",
  "What a run does when its model's provider dies mid-turn: it walks the fallback ladder, then re-walks it after a backoff, so a provider that recovers is reached instead of the run dying on its first pass. One setting governs chat runs, subagents, swarm launches, and consult reach-ups.",
  "A call carrying network: true still needs its approval under the session's approval mode; this dial only decides whether the ask can be granted at all. Off is the shipped default: a confined session cannot reach the network, so refusing the escalation outright keeps that promise visible instead of pricing a grant nobody can give. On makes it an ask — package installs, registry fetches and loopback dev servers stop failing with a shape error.",
  "A prefix also matches extra arguments. Deny wins over allow, including in unattended mode. Allow skips routine approval prompts; it does not widen command policy or network access.",
  "Most settings have a control on this screen; the rest — [security] extra_child_path_dirs, a provider detail, an agent roster entry — exist only in the file. The gateway validates a save before it lands and applies it to the running process, so a change needs no restart, and a save it refuses comes back with the parser's line and column and leaves the previous file in place. Your comments and formatting are kept: this path never reformats the file.",
];

const previousTab = state.settingsTab;
afterEach(() => {
  closeModal();
  state.settingsTab = previousTab;
});

describe("Advanced section introductions", () => {
  it("keeps visible help within 25 words and preserves full explanations", () => {
    state.settingsTab = "advanced";
    settingsModal();
    const paragraphs = [...document.querySelectorAll("#modalContent p.auto-help")];
    expect(paragraphs).toHaveLength(originals.length);
    for (const [index, paragraph] of paragraphs.entries()) {
      expect(paragraph.textContent.trim().split(/\s+/).length).toBeLessThanOrEqual(25);
      const disclosure = paragraph.nextElementSibling;
      expect(disclosure.tagName).toBe("DETAILS");
      expect(disclosure.open).toBe(false);
      expect(disclosure.querySelector("summary").textContent).toBe("Why");
      expect(disclosure.textContent.slice(3)).toBe(originals[index]);
    }
    expect(paragraphs[0].textContent).toContain("minimum 5");
    expect(paragraphs[1].textContent).toContain("next run");
    expect(paragraphs[1].textContent).toContain("never deleted");
  });
});
