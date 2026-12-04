// Voxel preview renderer: model parsing is pure and strict (a non-voxel artifact
// must never be drawn as an empty scene), and the render path degrades to null
// where the engine cannot draw — the panel then names the file instead of
// painting a blank box.

import { describe, it, expect } from "vitest";
import { parseVoxelModel, renderVoxelPreview, artifactPreview, rotateVoxelModel } from "./voxel-view.js";

const MODEL = JSON.stringify({
  version: 1,
  size: { x: 8, y: 10, z: 8 },
  palette: { wall: "#e8e0cf", roof: "#b0392b" },
  blocks: [
    { x: 1, y: 0, z: 1, c: "wall" },
    { x: 2, y: 3, z: 1, c: "roof" },
  ],
});

describe("parseVoxelModel", () => {
  it("accepts a model with a block list and keeps palette/size", () => {
    const model = parseVoxelModel(MODEL);
    expect(model.size).toEqual({ x: 8, y: 10, z: 8 });
    expect(model.palette.roof).toBe("#b0392b");
    expect(model.blocks).toHaveLength(2);
    expect(model.blocks[1]).toEqual({ x: 2, y: 3, z: 1, c: "roof" });
  });

  it("derives a bounding box when the model omits size", () => {
    const model = parseVoxelModel(
      JSON.stringify({ blocks: [{ x: 2, y: 4, z: 0, c: "wall" }] }),
    );
    expect(model.size).toEqual({ x: 3, y: 5, z: 1 });
  });

  it("rejects anything that is not voxel data", () => {
    for (const text of [
      "",
      "not json",
      "[]",
      JSON.stringify({ blocks: [] }),
      JSON.stringify({ blocks: [{ x: "a", y: 0, z: 0 }] }),
      JSON.stringify({ report: "ARTIFACT_OK" }),
      null,
      42,
    ]) {
      expect(parseVoxelModel(text)).toBeNull();
    }
  });
});

describe("renderVoxelPreview", () => {
  it("returns null instead of a blank image where the engine cannot draw", () => {
    // happy-dom has no 2D canvas: the contract is a null preview, so callers
    // fall back to naming the artifact rather than showing an empty frame.
    expect(renderVoxelPreview(MODEL)).toBeNull();
    expect(renderVoxelPreview("not a model")).toBeNull();
  });
});

describe("rotateVoxelModel", () => {
  it("turns blocks a quarter turn at a time and swaps the footprint", () => {
    const model = parseVoxelModel(
      JSON.stringify({
        size: { x: 4, y: 3, z: 2 },
        blocks: [{ x: 0, y: 1, z: 0, c: "wall" }],
      }),
    );
    // One quarter turn: x becomes depth-1-z, z becomes the old x.
    const quarter = rotateVoxelModel(model, 1);
    expect(quarter.size).toEqual({ x: 2, y: 3, z: 4 });
    expect(quarter.blocks[0]).toMatchObject({ x: 1, y: 1, z: 0 });
    // Four turns are the identity; negative and over-turn inputs normalize.
    expect(rotateVoxelModel(model, 4).blocks[0]).toMatchObject({ x: 0, z: 0 });
    expect(rotateVoxelModel(model, -3).blocks[0]).toMatchObject({ x: 1, z: 0 });
    // The input model is untouched (pure), so a caller can re-render from it.
    expect(model.blocks[0]).toMatchObject({ x: 0, z: 0 });
    expect(rotateVoxelModel(null, 1)).toBeNull();
  });
});

describe("artifactPreview", () => {
  it("ignores artifacts with no inline content", () => {
    expect(artifactPreview({ path: "x.png", mime: "image/png", size: 10 })).toBeNull();
    expect(artifactPreview(null)).toBeNull();
  });

  it("offers an inline SVG as an image", () => {
    const preview = artifactPreview({
      path: "scene.svg",
      mime: "image/svg+xml",
      size: 20,
      content: "<svg xmlns='http://www.w3.org/2000/svg'></svg>",
    });
    expect(preview.kind).toBe("image");
    expect(preview.src.startsWith("data:image/svg+xml;base64,")).toBe(true);
  });

  it("does not offer a preview for JSON that is not voxel data", () => {
    const preview = artifactPreview({
      path: "report.json",
      mime: "application/json",
      size: 20,
      content: JSON.stringify({ ok: true }),
    });
    expect(preview).toBeNull();
  });
});
