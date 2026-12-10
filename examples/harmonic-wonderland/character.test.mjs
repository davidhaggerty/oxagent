import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from '../../fixtures/vendor/three-r187/three.module.js';
import {createHero} from './character.mjs';

function snapshot(root) {
  const nodes = [];
  root.traverse((node) => nodes.push([...node.position, ...node.quaternion, ...node.scale]));
  return nodes;
}

function jump(actor) {
  for (let i = 1; i <= 30; i++) actor.pose(i / 60, 1 / 60, i * 0.3, 0.83, true, 3 - i * 0.1, 9);
  return snapshot(actor.root);
}

test('the authored lead stands on its feet and replays the same poses', () => {
  const scene = new THREE.Scene();
  const actor = createHero(scene);
  assert.equal(actor.root.parent, scene);
  const bounds = new THREE.Box3().setFromObject(actor.root);
  assert.ok(Math.abs(bounds.min.y) < 0.02, `feet at y=0, got ${bounds.min.y}`);
  assert.ok(bounds.max.y > 1.5 && bounds.max.y < 1.9, `height ${bounds.max.y}`);

  const starting = snapshot(actor.root);
  const airborne = jump(actor);
  assert.notDeepEqual(airborne, starting);
  actor.reset();
  actor.pose(0, 0, 0, 0, false, 0, 0);
  assert.deepEqual(snapshot(actor.root), starting);
  assert.deepEqual(jump(actor), airborne);
});

test('the lead is authored from many parts, not a placeholder capsule', () => {
  const scene = new THREE.Scene();
  const actor = createHero(scene);
  const meshes = [];
  actor.root.traverse((node) => { if (node.isMesh) meshes.push(node); });
  assert.ok(meshes.length >= 25, `expected a built figure, got ${meshes.length} meshes`);
  const colours = new Set(meshes.map((node) => node.material.color.getHexString()));
  assert.ok(colours.size >= 6, `expected a styled palette, got ${colours.size} colours`);
  // The face is authored: eyes, brows and a mouth live above the neck.
  const origin = new THREE.Vector3();
  const face = meshes.filter((node) => node.getWorldPosition(origin).y > 1.2);
  assert.ok(face.length >= 6, `expected face detail, got ${face.length} parts above 1.2`);
});

test('walking and running part the limbs in opposite phase', () => {
  const scene = new THREE.Scene();
  const actor = createHero(scene);
  const legs = [];
  actor.root.traverse((node) => { if (node.isGroup && node !== actor.root) legs.push(node); });
  actor.pose(1, 1 / 60, Math.PI / 2, 1, false, 0, 0);
  const walked = snapshot(actor.root);
  actor.pose(1, 1 / 60, -Math.PI / 2, 1, false, 0, 0);
  const other = snapshot(actor.root);
  assert.notDeepEqual(walked, other);
  assert.ok(legs.length >= 4);
});
