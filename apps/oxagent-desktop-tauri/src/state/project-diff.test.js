// The working-tree diff's cache lifecycle (state/project-diff.js): one key
// scheme shared by the panel and the actions layer, and the invalidation a
// finished run fires.

import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { state } from "../test/_harness.js";
import {
  projectDiffCacheKey,
  reviewDiffScope,
  hasProjectDiff,
  invalidateProjectDiffs,
  registerProjectDiffRefresh,
} from "./project-diff.js";

beforeEach(() => {
  state.projectDiffCache = {};
  state.selectedFilePath = null;
});

afterEach(() => {
  registerProjectDiffRefresh(null);
});

describe("project-diff scope keys", () => {
  it("keys the whole working tree apart from any file", () => {
    // Three call sites derive this key (the fetch, the panel's read, the
    // staleness check); one missing underscore between them is a panel that
    // never finds its own diff.
    expect(projectDiffCacheKey(null)).toBe("__full__");
    expect(projectDiffCacheKey("")).toBe("__full__");
    expect(projectDiffCacheKey("src/a.rs")).toBe("src/a.rs");
  });

  it("reads the file in focus as the scope, and no file as the whole tree", () => {
    expect(reviewDiffScope()).toBeNull();
    state.selectedFilePath = "src/a.rs";
    expect(reviewDiffScope()).toBe("src/a.rs");
  });

  it("tells a first load from a revalidation", () => {
    expect(hasProjectDiff(null)).toBe(false);
    state.projectDiffCache = { __full__: { files: [] } };
    expect(hasProjectDiff(null)).toBe(true);
    // A scoped miss is a miss even with the whole tree cached.
    expect(hasProjectDiff("src/a.rs")).toBe(false);
  });
});

describe("project-diff invalidation", () => {
  it("drops every scope and re-reads the one on screen", () => {
    const refresh = vi.fn();
    registerProjectDiffRefresh(refresh);
    state.projectDiffCache = { __full__: { files: [] }, "src/a.rs": { files: [] } };
    invalidateProjectDiffs();
    // A run just wrote to the tree: the whole-tree scope AND the per-file
    // scopes are pre-run views, not just the one being displayed.
    expect(state.projectDiffCache).toEqual({});
    expect(refresh).toHaveBeenCalledTimes(1);
  });

  it("clears the cache even with no re-fetch registered", () => {
    // The registration is the actions layer's; the invalidation must not
    // depend on it having run.
    registerProjectDiffRefresh(null);
    state.projectDiffCache = { __full__: { files: [] } };
    expect(() => invalidateProjectDiffs()).not.toThrow();
    expect(state.projectDiffCache).toEqual({});
  });
});
