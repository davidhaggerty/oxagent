// Benchmark-mode render surface: the "Bench" composer pill and its hint bar.
//
// Benchmark mode pins the seeded `benchmark-engineer` prompt preset as the
// session's system-prompt override (the same write the System Prompt modal
// makes, and the same pin `/benchmark-mode on` performs server-side) so the
// agent runs as a benchmark engineer: authoring, running, and analyzing
// benchmarks through the benchmark tools. Like the Plan pill it is a
// capability layer, not a dispatch mode — it applies to whichever of
// Chat/Auto/Swarm is active, including the swarm parent turn.
//
// This module owns no state: the pill renders from the `state.benchmarkMode`
// mirror (hydrated by api.js on session load via string-equality with the
// preset body), and the toggle action lives in actions/swarm.js beside its
// plan-mode sibling.

import { state, getBenchmarkMode } from "../state.js";


/// A one-line hint above the composer while benchmark mode is active — same
/// chrome as the swarm/auto hint bars. States the contract plainly: the agent
/// uses benchmark tools, and lifecycle actions stay approval-gated.
export function benchmarkModeHint(sessionId) {
  const id = sessionId || state.selectedSessionId;
  if (!id || !getBenchmarkMode(id)) return "";
  return `<div class="swarm-hint swarm-hint--ready benchmark-mode-hint"><span><strong>Benchmark mode</strong> — the agent runs as a benchmark engineer and uses the benchmark tools; creating and running benchmarks stays approval-gated.</span></div>`;
}
