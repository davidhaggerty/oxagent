// Voxel artifact preview — the app-side renderer for a `*.vox.json` artifact.
//
// The visual-voxel benchmark's deliverable is deliberately DATA (blocks, not a
// page), so the harness can grade structure without a screenshot. That leaves the
// app to draw it: this module turns the artifact JSON into a PNG data URL at load
// time, which keeps every render path pure (the panel/gallery emit an <img> from
// state; nothing mounts a canvas inside the patch cycle and nothing redraws on
// re-render).
//
// The camera is fixed (isometric, one quarter turn, light from the viewer's
// upper left) so two models' pagodas are compared at the same angle, scale and
// shading — that is the whole point of a side-by-side.

const PHI_TOP = 1.0;
const PHI_LEFT = 0.72;
const PHI_RIGHT = 0.5;

// A `*.vox.json` model: {version, size:{x,y,z}, palette:{name:#hex}, blocks:[{x,y,z,c}]}.
// Anything that does not carry a usable block list returns null — the caller then
// treats the artifact as opaque text rather than guessing.
export function parseVoxelModel(text) {
  if (typeof text !== "string" || !text.trim()) return null;
  let doc;
  try {
    doc = JSON.parse(text);
  } catch {
    return null;
  }
  if (!doc || typeof doc !== "object") return null;
  if (!Array.isArray(doc.blocks) || doc.blocks.length === 0) return null;
  const size = doc.size && typeof doc.size === "object" ? doc.size : {};
  const dims = {
    x: Number(size.x) || 0,
    y: Number(size.y) || 0,
    z: Number(size.z) || 0,
  };
  for (const block of doc.blocks) {
    if (!block || typeof block !== "object") return null;
    if (!Number.isFinite(Number(block.x)) || !Number.isFinite(Number(block.y)) || !Number.isFinite(Number(block.z))) {
      return null;
    }
  }
  if (!dims.x || !dims.y || !dims.z) {
    // Derive a bounding box when the model omits one; a preview is still worth
    // drawing, and the size fields are advisory for rendering.
    dims.x = Math.max(...doc.blocks.map((b) => Number(b.x))) + 1;
    dims.y = Math.max(...doc.blocks.map((b) => Number(b.y))) + 1;
    dims.z = Math.max(...doc.blocks.map((b) => Number(b.z))) + 1;
  }
  return {
    size: dims,
    palette: doc.palette && typeof doc.palette === "object" ? doc.palette : {},
    blocks: doc.blocks.map((block) => ({
      x: Number(block.x),
      y: Number(block.y),
      z: Number(block.z),
      c: String(block.c || ""),
    })),
  };
}

/// Rotate a model by whole quarter turns around the vertical axis, so the same
/// artifact can be inspected from another side. Pure (a new model out, the input
/// untouched) — the caller re-renders from it instead of keeping a live canvas.
export function rotateVoxelModel(model, angle = 0) {
  if (!model) return null;
  const turns = ((Math.round(angle) % 4) + 4) % 4;
  if (turns === 0) return model;
  const { size } = model;
  let blocks = model.blocks;
  let width = size.x;
  let depth = size.z;
  for (let turn = 0; turn < turns; turn += 1) {
    blocks = blocks.map((block) => ({ ...block, x: depth - 1 - block.z, z: block.x }));
    const nextWidth = depth;
    depth = width;
    width = nextWidth;
  }
  return { ...model, size: { x: width, y: size.y, z: depth }, blocks };
}

function shade(hex, factor) {  const fallback = "#8a8f98";
  const value = typeof hex === "string" && /^#[0-9a-f]{6}$/i.test(hex) ? hex : fallback;
  const n = parseInt(value.slice(1), 16);
  const channel = (shift) => Math.min(255, Math.round(((n >> shift) & 255) * factor));
  return `rgb(${channel(16)},${channel(8)},${channel(0)})`;
}

/// Draw an isometric view of `model` onto a fresh canvas and return it. Exported
/// for tests/tools; the app path uses [`renderVoxelPreview`]. `angle` is whole
/// quarter turns around the vertical axis (a re-render, never a live rotation).
export function drawVoxel(model, { width = 520, height = 380, angle = 0 } = {}) {
  const view = rotateVoxelModel(model, angle);
  if (!view || !Array.isArray(view.blocks) || !view.blocks.length) return null;
  if (typeof document === "undefined") return null;
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(width));
  canvas.height = Math.max(1, Math.round(height));
  let ctx = null;
  try {
    ctx = canvas.getContext("2d");
  } catch {
    ctx = null;
  }
  if (!ctx) return null;

  const { size } = view;
  const span = Math.max(size.x, size.z) + 2;
  const tile = Math.min(width / (span * 2), height / (size.y * 0.78 + span));
  const halfWidth = tile * 0.87;
  const halfHeight = tile * 0.5;
  const originX = canvas.width / 2;
  const originY = tile * 0.5 + span * halfHeight * 0.5;

  const pointOf = (block) => [
    originX + (block.x - block.z) * halfWidth,
    originY + (block.x + block.z) * halfHeight - block.y * tile * 0.78,
  ];
  // Ascending depth (x + z - y is the view axis): far faces first.
  const ordered = [...view.blocks].sort(
    (a, b) => a.x + a.z - a.y - (b.x + b.z - b.y) || a.y - b.y,
  );

  const lift = tile * 0.28;
  for (const block of ordered) {
    const [sx, sy] = pointOf(block);
    const base = view.palette[block.c] || "#8a8f98";
    // top
    ctx.fillStyle = shade(base, PHI_TOP);
    ctx.beginPath();
    ctx.moveTo(sx, sy - lift);
    ctx.lineTo(sx + halfWidth, sy - lift + halfHeight);
    ctx.lineTo(sx, sy - lift + halfHeight * 2);
    ctx.lineTo(sx - halfWidth, sy - lift + halfHeight);
    ctx.closePath();
    ctx.fill();
    // left face
    ctx.fillStyle = shade(base, PHI_LEFT);
    ctx.beginPath();
    ctx.moveTo(sx - halfWidth, sy - lift + halfHeight);
    ctx.lineTo(sx, sy - lift + halfHeight * 2);
    ctx.lineTo(sx, sy - lift + halfHeight * 2 + tile * 0.78);
    ctx.lineTo(sx - halfWidth, sy - lift + halfHeight + tile * 0.78);
    ctx.closePath();
    ctx.fill();
    // right face
    ctx.fillStyle = shade(base, PHI_RIGHT);
    ctx.beginPath();
    ctx.moveTo(sx + halfWidth, sy - lift + halfHeight);
    ctx.lineTo(sx, sy - lift + halfHeight * 2);
    ctx.lineTo(sx, sy - lift + halfHeight * 2 + tile * 0.78);
    ctx.lineTo(sx + halfWidth, sy - lift + halfHeight + tile * 0.78);
    ctx.closePath();
    ctx.fill();
  }
  return canvas;
}

/// Render a voxel artifact's text to a PNG data URL, or null when the text is not
/// a voxel model or the engine cannot draw (a headless test DOM returns null and
/// the panel falls back to naming the file).
export function renderVoxelPreview(text, options) {
  const model = parseVoxelModel(text);
  if (!model) return null;
  const canvas = drawVoxel(model, options);
  if (!canvas || typeof canvas.toDataURL !== "function") return null;
  try {
    return canvas.toDataURL("image/png");
  } catch {
    return null;
  }
}

function base64FromString(value) {
  if (typeof btoa !== "function") return null;
  try {
    return btoa(unescape(encodeURIComponent(value)));
  } catch {
    return null;
  }
}

/// Resolve the preview an artifact can offer: a rendered voxel scene, or an
/// inline SVG (which is already a document the browser can show). Returns
/// `{ kind, src }` or null — never a broken <img>.
export function artifactPreview(artifact) {
  if (!artifact || typeof artifact.content !== "string" || !artifact.content) return null;
  const mime = String(artifact.mime || "");
  if (mime === "application/json") {
    const src = renderVoxelPreview(artifact.content);
    return src ? { kind: "voxel", src } : null;
  }
  if (mime === "image/svg+xml") {
    const encoded = base64FromString(artifact.content);
    return encoded ? { kind: "image", src: `data:image/svg+xml;base64,${encoded}` } : null;
  }
  return null;
}
