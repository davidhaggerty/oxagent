// The reference build's lead: an anime-styled character authored in code.
//
// The brief ships no model, no rig and no textures, so this module builds the
// whole figure from three.js primitives — a part hierarchy the game animates
// through `pose()` with the locomotion state it already tracks (elapsed time,
// stride phase, ground speed, airborne flag, vertical velocity, acceleration).
// Every pose is a pure function of those numbers: no randomness, so a reload
// reproduces the same frame.
import {
  BoxGeometry, CapsuleGeometry, ConeGeometry, CylinderGeometry, DoubleSide,
  Group, Mesh, MeshToonMaterial, SphereGeometry, TorusGeometry,
} from '../../fixtures/vendor/three-r187/three.module.js';

const SKIN = '#ffdfc9', SKIN_SHADE = '#e8b39b';
const HAIR = '#7a4bd8', HAIR_LIGHT = '#a986ff';
const COAT = '#5ad6c6', COAT_DARK = '#2e9d95';
const TRIM = '#ffe08a', INK = '#231436', EYE = '#2a1b4d';
const SCARF = '#ff86c8';

function toon(color, extra = {}) {
  return new MeshToonMaterial({ color, ...extra });
}

function part(parent, geometry, material, { x = 0, y = 0, z = 0, rx = 0, ry = 0, rz = 0, sx = 1, sy = 1, sz = 1 } = {}) {
  const node = new Mesh(geometry, material);
  node.position.set(x, y, z);
  node.rotation.set(rx, ry, rz);
  node.scale.set(sx, sy, sz);
  parent.add(node);
  return node;
}

function joint(parent, { x = 0, y = 0, z = 0 } = {}) {
  const node = new Group();
  node.position.set(x, y, z);
  parent.add(node);
  return node;
}

/**
 * Build the lead. Returns `{root, pose, reset, dispose, height}`; `root` sits
 * with its origin between the feet, faces `+Z`, and is ~1.72 units tall.
 */
export function createHero(parent) {
  const root = new Group();
  root.name = 'lead';
  parent.add(root);

  const materials = {
    skin: toon(SKIN), skinShade: toon(SKIN_SHADE),
    hair: toon(HAIR), hairLight: toon(HAIR_LIGHT),
    coat: toon(COAT), coatDark: toon(COAT_DARK, { side: DoubleSide }),
    trim: toon(TRIM), ink: toon(INK), eye: toon(EYE),
    scarf: toon(SCARF, { side: DoubleSide }),
    white: toon('#ffffff'),
  };

  const hips = joint(root, { y: 0.94 });
  const spine = joint(hips, { y: 0.04 });
  const chest = joint(spine, { y: 0.30 });
  const neck = joint(chest, { y: 0.20 });
  const head = joint(neck, { y: 0.12 });

  // Torso: a soft barrel, a high collar, a sash and a short skirt.
  part(chest, new CylinderGeometry(0.17, 0.2, 0.4, 16), materials.coat, { y: 0.04 });
  part(chest, new CylinderGeometry(0.175, 0.19, 0.09, 16), materials.coatDark, { y: -0.13 });
  part(chest, new TorusGeometry(0.19, 0.035, 8, 20), materials.scarf, { y: 0.16, rx: Math.PI / 2 });
  part(chest, new TorusGeometry(0.2, 0.012, 6, 20), materials.trim, { y: 0.02, rx: Math.PI / 2 });
  part(hips, new CylinderGeometry(0.19, 0.31, 0.28, 16, 1, true), materials.coatDark, { y: 0.02 });
  part(hips, new TorusGeometry(0.3, 0.014, 6, 22), materials.trim, { y: -0.11, rx: Math.PI / 2 });

  // Head: face, hair cap, twin tails, big eyes with highlights, brows, mouth.
  part(head, new SphereGeometry(0.172, 24, 18), materials.skin, { sy: 1.05 });
  part(head, new SphereGeometry(0.188, 24, 18, Math.PI * 0.32, Math.PI * 1.36, 0, Math.PI * 0.72), materials.hair, { z: -0.012, sy: 1.02 });
  part(head, new SphereGeometry(0.176, 20, 12, Math.PI * 0.15, Math.PI * 1.7, 0, Math.PI * 0.3), materials.hairLight, { y: 0.075, z: 0.03 });
  for (const side of [-1, 1]) {
    part(head, new ConeGeometry(0.062, 0.2, 10), materials.hair, { x: side * 0.09, y: 0.13, z: 0.075, rz: side * -0.42 });
    part(head, new TorusGeometry(0.036, 0.009, 6, 12), materials.trim, { x: side * 0.168, y: 0.0, z: 0.0, ry: Math.PI / 2 });
  }
  const tails = [-1, 1].map((side) => {
    const tail = joint(head, { x: side * 0.165, y: 0.055, z: -0.07 });
    part(tail, new CapsuleGeometry(0.062, 0.34, 6, 12), materials.hair, { y: -0.18, rx: 0.16 });
    part(tail, new ConeGeometry(0.055, 0.16, 10), materials.hairLight, { y: -0.4, rx: Math.PI });
    return { node: tail, side };
  });
  const eyes = [-1, 1].map((side) => {
    const eye = part(head, new SphereGeometry(0.05, 16, 12), materials.eye, {
      x: side * 0.066, y: 0.0, z: 0.148, sx: 1, sy: 0.92, sz: 0.42,
    });
    const glint = part(eye, new SphereGeometry(0.016, 10, 8), materials.white, { x: side * 0.012, y: 0.014, z: 0.86 });
    return { eye, glint, side };
  });
  const brows = [-1, 1].map((side) => part(head, new BoxGeometry(0.062, 0.014, 0.02), materials.ink, {
    x: side * 0.068, y: 0.078, z: 0.158, rz: side * 0.12,
  }));
  const mouth = part(head, new TorusGeometry(0.026, 0.007, 6, 12, Math.PI), materials.ink, { y: -0.082, z: 0.152, rx: Math.PI, rz: Math.PI });

  // Arms and legs: two joints each so knees and elbows bend on the beat.
  const arms = [-1, 1].map((side) => {
    const shoulder = joint(chest, { x: side * 0.21, y: 0.13 });
    part(shoulder, new SphereGeometry(0.062, 12, 10), materials.coat, { y: 0.01 });
    part(shoulder, new CapsuleGeometry(0.045, 0.2, 4, 10), materials.coatDark, { y: -0.13 });
    const elbow = joint(shoulder, { y: -0.25 });
    part(elbow, new CapsuleGeometry(0.04, 0.19, 4, 10), materials.skinShade, { y: -0.11 });
    part(elbow, new SphereGeometry(0.048, 12, 10), materials.skin, { y: -0.23 });
    return { shoulder, elbow, side };
  });
  const legs = [-1, 1].map((side) => {
    const hip = joint(hips, { x: side * 0.085, y: -0.02 });
    part(hip, new CapsuleGeometry(0.058, 0.30, 4, 10), materials.coatDark, { y: -0.22 });
    const knee = joint(hip, { y: -0.44 });
    part(knee, new CapsuleGeometry(0.05, 0.30, 4, 10), materials.skinShade, { y: -0.21 });
    const ankle = joint(knee, { y: -0.42 });
    part(ankle, new BoxGeometry(0.1, 0.07, 0.22), materials.coat, { y: -0.025, z: 0.045 });
    return { hip, knee, ankle, side };
  });

  const rest = { hipsY: hips.position.y, chestY: chest.position.y };
  let blinkClock = 0, sway = 0;

  /** Drive one frame. Args mirror the game's locomotion state. */
  function pose(t = 0, dt = 0, stride = 0, speed = 0, airborne = false, lift = 0, acceleration = 0) {
    const step = Math.min(0.05, Math.max(0, dt));
    speed = Math.min(1, Math.max(0, speed));
    const wave = Math.sin(stride);
    const lean = Math.min(0.16, Math.max(-0.16, acceleration * 0.008));
    sway += (wave * speed - sway) * Math.min(1, step * 9);

    hips.position.y = 0.94 + (airborne ? 0.02 : 0.012 * Math.abs(wave) * speed) + 0.006 * Math.sin(t * 2.1);
    hips.rotation.set(0, 0.06 * sway, 0.03 * sway);
    chest.rotation.set(0.1 * speed + lean, -0.1 * sway, -0.04 * sway);
    chest.scale.y = 1 + 0.012 * Math.sin(t * 1.7);
    neck.rotation.set(airborne ? Math.max(-0.16, Math.min(0.16, -lift * 0.02)) : -0.02 * speed, 0.18 * Math.sin(t * 0.7) * (1 - speed), 0.03 * Math.sin(t * 1.1));

    for (const { shoulder, elbow, side } of arms) {
      const swing = wave * side;
      shoulder.rotation.set(airborne ? -0.9 : swing * 0.5 * speed, -0.1 * side * swing * speed, side * (airborne ? 1.05 : 0.22 + 0.1 * speed));
      elbow.rotation.set(0, 0, -side * (0.32 + 0.42 * speed + (airborne ? 0.4 : 0)));
    }
    for (const { hip, knee, ankle, side } of legs) {
      const phase = wave * side;
      hip.rotation.x = airborne ? -0.5 + side * 0.22 : phase * 0.62 * speed;
      knee.rotation.x = airborne ? 0.75 + side * 0.2 : Math.max(0, -phase) * 0.85 * speed;
      ankle.rotation.x = airborne ? -0.2 : Math.max(0, phase) * 0.26 * speed;
    }
    for (const { node, side } of tails) {
      node.rotation.set(-0.12 * speed - (airborne ? 0.22 : 0) - 0.06 * Math.sin(t * 2.3 + side), side * 0.22 * sway, side * 0.3 - 0.3 * sway);
    }

    // Eyes: a two-frame blink every ~4.1s, brows lift on jumps, mouth opens in the air.
    blinkClock = (blinkClock + step) % 4.1;
    const blink = blinkClock > 3.95 ? Math.max(0, 1 - Math.abs(blinkClock - 3.99) / 0.04) : 0;
    for (const { eye, glint } of eyes) {
      eye.scale.y = 0.92 * (1 - 0.9 * blink);
      glint.visible = blink < 0.5;
    }
    for (const brow of brows) brow.position.y = 0.078 + (airborne ? 0.012 : 0);
    mouth.scale.set(1, airborne ? 1.9 : 1 + 0.15 * speed, 1);
  }

  function reset() {
    hips.position.y = rest.hipsY;
    chest.position.y = rest.chestY;
    chest.scale.set(1, 1, 1);
    hips.rotation.set(0, 0, 0);
    chest.rotation.set(0, 0, 0);
    neck.rotation.set(0, 0, 0);
    for (const { shoulder, elbow } of arms) {
      shoulder.rotation.set(0, 0, 0);
      elbow.rotation.set(0, 0, 0);
    }
    for (const { hip, knee, ankle } of legs) {
      hip.rotation.set(0, 0, 0);
      knee.rotation.set(0, 0, 0);
      ankle.rotation.set(0, 0, 0);
    }
    for (const { node, side } of tails) node.rotation.set(0, 0, side * 0.3);
    for (const { eye, glint } of eyes) {
      eye.scale.y = 0.92;
      glint.visible = true;
    }
    mouth.scale.set(1, 1, 1);
    sway = 0;
    blinkClock = 0;
    // The rest state is the idle pose, so a reset frame and a paused first
    // frame are the same frame.
    pose(0, 0, 0, 0, false, 0, 0);
  }

  function dispose() {
    root.removeFromParent();
    const seen = new Set();
    root.traverse((node) => {
      if (node.geometry && !seen.has(node.geometry)) {
        seen.add(node.geometry);
        node.geometry.dispose();
      }
    });
    for (const material of Object.values(materials)) material.dispose();
  }

  reset();
  return { root, pose, reset, dispose, height: 1.72 };
}
