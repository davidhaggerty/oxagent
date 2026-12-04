// Barrel for the benchmarks/ module tree. Re-exports the public surface that
// render.js (and render/chat.js) consume, assembled from the four surfaces:
// scorecard (run detail + task rows), comparison (run-comparison table),
// definition (read-only drill-in + definition card), and lab-panel (the
// Benchmarks tab grid + run/queue cards).
//
// This file replaces the former single render/benchmarks.js. The import path
// "./render/benchmarks" resolves here unchanged, so render.js's re-export and
// chat.js's sibling import keep working.

export { renderBenchmarkDetail, taskResultRow, scoringDescription, taskFactsTrail, fixtureDescription } from "./scorecard.js";
export { renderComparisonView } from "./comparison.js";
export { renderArtifactGallery } from "./gallery.js";
export { renderBenchmarkDefinition, definitionCardActions } from "./definition.js";
export { benchmarkPanel, runCardActions } from "./lab-panel.js";
