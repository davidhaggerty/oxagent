import assert from 'node:assert/strict';
import test from 'node:test';
import * as THREE from '../../fixtures/harmonic-wonderland-v2/vendor/three.module.js';
import {createFigurine} from '../../fixtures/harmonic-wonderland-v2/figurine.mjs';

function snapshot(root) {
  const nodes=[];
  root.traverse(node=>nodes.push([...node.position,...node.quaternion,...node.scale]));
  return nodes;
}

test('the supplied heroine stands on the ground and can replay the same poses',()=>{
  const scene=new THREE.Scene(), actor=createFigurine(THREE,scene);
  assert.equal(actor.root.parent,scene);
  const bounds=new THREE.Box3().setFromObject(actor.root);
  assert.ok(Math.abs(bounds.min.y)<.02);
  assert.ok(bounds.max.y>2 && bounds.max.y<2.2);
  const starting=snapshot(actor.root);
  function jump() {
    for(let i=1;i<=30;i++) actor.pose(i/60,1/60,i*.3,.83,true,3-i*.1,9);
    return snapshot(actor.root);
  }
  const airborne=jump();
  assert.notDeepEqual(airborne,starting);
  actor.reset(); actor.pose(0,0,0,0,false,0,0);
  assert.deepEqual(snapshot(actor.root),starting);
  assert.deepEqual(jump(),airborne);
});

test('the regional casts have distinct gestures without changing the heroine',()=>{
  const scene=new THREE.Scene(), actor=createFigurine(THREE,scene);
  const initial=snapshot(actor.root);
  const casts=['petal','tide','prism'].map(finish=>{
    const figure=createFigurine(THREE,scene,{finish});
    figure.display(finish);
    return snapshot(figure.root);
  });
  assert.equal(new Set(casts.map(c=>JSON.stringify(c))).size,3);
  assert.deepEqual(snapshot(actor.root),initial);
});
