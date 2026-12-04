// ESM shim over the vendored Chart.js UMD bundle.
//
// Chart.js ships two builds: an ESM build that externalizes `@kurkle/color`
// (so it needs npm-installed peer deps — incompatible with our zero-npm-dep
// vendoring), and a self-contained UMD bundle that inlines everything but
// attaches to a global instead of exposing an ES export. This shim bridges
// that gap: importing the UMD for its side effect registers `Chart` on
// `globalThis`, and we re-export it as a named ES export so feature modules
// can do `import { Chart } from "../lib/chart.js"` exactly as if it were a
// normal package.
//
// Matches the `src/lib/morphdom.js` vendoring precedent (one dropped file, no
// npm dependency). The UMD itself is `chart.umd.js` (~200kb, self-contained).

import "./chart.umd.js";

// The UMD wrapper assigns `Chart` to `globalThis` (its `(t = globalThis, t).Chart
// = e()` branch). Read it back off the global for the re-export.
export const Chart = globalThis.Chart;
