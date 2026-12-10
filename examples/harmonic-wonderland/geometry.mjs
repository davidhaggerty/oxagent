import * as T from '../../fixtures/harmonic-wonderland-v3/vendor/three.module.js';
export const {sin, cos, PI, hypot, abs} = Math;
export const TAU = 2 * PI;
export const clamp = T.MathUtils.clamp;
export function seeded(seed) {
  return () => ((seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0) / 4294967296);
}
const materials = new Map();
export function mat(color, glow = 0, metal = 0) {
  const key = `${color}:${glow}:${metal}`;
  if (!materials.has(key)) materials.set(key, new T.MeshStandardMaterial({color, emissive: color, emissiveIntensity: glow, roughness: .72 - metal * .48, metalness: metal}));
  return materials.get(key);
}
const geometries = {
  orb: new T.SphereGeometry(1, 16, 12), facet: new T.IcosahedronGeometry(1, 0),
  rod: new T.CylinderGeometry(.76, 1, 1, 12), cone: new T.ConeGeometry(1, 1, 8),
  ring: new T.TorusGeometry(1,.032,8,64), cube: new T.BoxGeometry(1,1,1)
};
export function group(parent, x=0, y=0, z=0) {
  const obj = new T.Group(); parent.add(obj); obj.position.set(x,y,z); return obj;
}
export function mesh(parent, geo, material, x=0, y=0, z=0, sx=1, sy=sx, sz=sx) {
  const obj = new T.Mesh(geometries[geo] ?? geo, material); parent.add(obj);
  obj.position.set(x,y,z); obj.scale.set(sx,sy,sz); return obj;
}
export function tube(parent, points, radius, material, segments=16) {
  const line = new T.CatmullRomCurve3(points.map(p=>new T.Vector3(...p)));
  return mesh(parent,new T.TubeGeometry(line,segments,radius,7,false),material);
}
export function lathe(parent, profile, material) {
  return mesh(parent,new T.LatheGeometry(profile.map(p=>new T.Vector2(...p)),48),material);
}
export function ellipse(parent,m,x,y,z,sx,sy,sz,roll=0) {
  const obj=mesh(parent,'orb',m,x,y,z,sx,sy,sz); obj.rotation.z=roll; return obj;
}
