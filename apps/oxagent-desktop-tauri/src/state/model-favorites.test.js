// Tests for the model picker's favorite store: the row ids the operator
// pinned (profile ids and `<connection>::<model>` detected pins), persisted
// so the Favorites section at the top of the popover survives reloads.

import { describe, it, expect, beforeEach } from "vitest";
import { modelFavoriteIds, isModelFavorite, toggleModelFavorite } from "./model-favorites.js";

beforeEach(() => {
  localStorage.removeItem("oxagent.modelFavorites");
});

describe("model favorites", () => {
  it("reads empty when nothing has been pinned", () => {
    expect(modelFavoriteIds()).toEqual([]);
    expect(isModelFavorite("ds-pro")).toBe(false);
  });

  it("remembers pinned rows, newest first, and toggles off", () => {
    toggleModelFavorite("ds-pro");
    toggleModelFavorite("conn::model-a");
    expect(modelFavoriteIds()).toEqual(["conn::model-a", "ds-pro"]);
    expect(isModelFavorite("ds-pro")).toBe(true);
    toggleModelFavorite("ds-pro");
    expect(modelFavoriteIds()).toEqual(["conn::model-a"]);
    expect(isModelFavorite("ds-pro")).toBe(false);
  });

  it("de-duplicates: a re-pin after an un-pin moves the id to the front", () => {
    toggleModelFavorite("ds-pro");
    toggleModelFavorite("conn::model-a");
    // Toggling a pinned id removes it (the pin button is a toggle, not a
    // no-op re-add); pinning it again moves it to the front, so favorites
    // order tracks what the operator pinned most recently.
    toggleModelFavorite("ds-pro");
    expect(modelFavoriteIds()).toEqual(["conn::model-a"]);
    toggleModelFavorite("ds-pro");
    expect(modelFavoriteIds()).toEqual(["ds-pro", "conn::model-a"]);
  });

  it("ignores an empty id (a row always carries one, but the handler guards)", () => {
    toggleModelFavorite(null);
    toggleModelFavorite(undefined);
    toggleModelFavorite("");
    expect(modelFavoriteIds()).toEqual([]);
    expect(isModelFavorite("")).toBe(false);
    expect(isModelFavorite(null)).toBe(false);
  });

  it("caps the list — favorites are a curated view, not an archive", () => {
    for (let i = 0; i < 120; i += 1) toggleModelFavorite(`row-${i}`);
    const ids = modelFavoriteIds();
    expect(ids.length).toBe(100);
    expect(ids[0]).toBe("row-119");
  });

  it("treats an unreadable stored value as empty rather than throwing", () => {
    localStorage.setItem("oxagent.modelFavorites", "not json");
    expect(modelFavoriteIds()).toEqual([]);
    localStorage.setItem("oxagent.modelFavorites", JSON.stringify({ a: 1 }));
    expect(modelFavoriteIds()).toEqual([]);
    localStorage.setItem("oxagent.modelFavorites", JSON.stringify(["ds-pro", 42, null]));
    expect(modelFavoriteIds()).toEqual(["ds-pro"]);
  });
});
