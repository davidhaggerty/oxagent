#!/usr/bin/env node
// Which engine a drill run uses, and the browser that follows from it.
//
// A leaf module on purpose: drills that own their whole stack (their own
// gateway, ports, and token — `slash-gauntlet`) cannot import `lib.mjs`, whose
// env contract throws at import without OXAGENT_GATEWAY_TOKEN. Engine choice
// has no env contract of its own, so it lives here and `lib.mjs` builds on it.
//
// The shipped shell renders WKWebView; the drills launch chromium because it is
// the fast, headless-friendly default. The DOM-heavy set (`keyboard-batch`,
// `menus-batch`, `project-journey`, `slash-gauntlet`) therefore also runs
// through the app's own engine family — `--engine=webkit` on the command line,
// or OXMARK_DRILL_ENGINE for loops that rotate engines without building an
// argv. `npx playwright-core install webkit` once per machine; a missing
// browser fails loudly at launch, so the lane stays opt-in.
//
// Playwright's WebKit is the same engine family as the system WKWebView (HTML
// parser, JavaScriptCore, compositing core), pinned to a Playwright build
// rather than the macOS one. It catches engine-divergence classes; behavior
// that tracks the macOS build (the IOSurface recycle pool) still needs the real
// app.

import { chromium, webkit } from "playwright-core";

/// The engine this run selected: `--engine=<chromium|webkit>` first, then
/// OXMARK_DRILL_ENGINE, else chromium. An unknown value fails loudly rather
/// than quietly running the default and reporting a pass for a lane that never
/// ran.
export function drillEngine(argv = process.argv.slice(2)) {
  const flag = argv.find((argument) => argument.startsWith("--engine="));
  const engine = flag ? flag.slice("--engine=".length) : process.env.OXMARK_DRILL_ENGINE || "chromium";
  if (engine !== "chromium" && engine !== "webkit") {
    throw new Error(`unknown drill engine '${engine}' — use --engine=chromium or --engine=webkit`);
  }
  return engine;
}

/// A browser for drills that drive their own pages instead of `lib.mjs`'s
/// seeded one, on the same engine resolution and the same headless default, so
/// a drill can move between the two without changing how its engine is chosen.
export async function launchDrillBrowser({ engine = drillEngine(), headless = true } = {}) {
  const launcher = engine === "webkit" ? webkit : chromium;
  const browser = await launcher.launch({ headless });
  return { browser, engine };
}
