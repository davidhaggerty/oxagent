import * as T from 'three';
import {OrbitControls} from '../../fixtures/abyssal-bloom/vendor/OrbitControls.js';

const $ = (s) => document.querySelector(s);
const V = (x=0,y=0,z=0) => new T.Vector3(x,y,z);
const TAU = Math.PI*2;
let seed = 70816;
const random = () => ((seed = (Math.imul(seed,1664525)+1013904223)>>>0)/4294967296);
const range = (a,b) => a+(b-a)*random();
const renderer = new T.WebGLRenderer({antialias:true});
renderer.setPixelRatio(Math.min(1.65,devicePixelRatio));
renderer.toneMapping = T.ACESFilmicToneMapping;
renderer.toneMappingExposure = 1.25;
$('#dive').prepend(renderer.domElement);
const scene = new T.Scene();
scene.background = new T.Color('#07192e');
scene.fog = new T.FogExp2('#0b2440',.023);
const camera = new T.PerspectiveCamera(51,1,.18,165);
const controls = new OrbitControls(camera,renderer.domElement);
controls.enableDamping = true;
controls.minDistance = 4;
controls.maxDistance = 49;
controls.maxPolarAngle = Math.PI*.53;
const shots = [[V(15,8.3,22),V(-.4,3.1,-2)],[V(6,8,13),V(2,6,-2)],[V(0,4.4,10),V(-5,1.9,2)]];
const portraitOffset = V(-5,3,7);
const shotEye = (i) => shots[i][0].clone().addScaledVector(portraitOffset,innerWidth<650?.62:0);
camera.position.copy(shotEye(0));
controls.target.copy(shots[0][1]);
controls.update();
scene.add(new T.HemisphereLight('#8cdbff','#33133b',1.35));
const sun = new T.DirectionalLight('#76ffe3',2.6);
sun.position.set(-10,19,-9);
scene.add(sun);
const rim = new T.DirectionalLight('#9374ff',1.8);
rim.position.set(13,5,-17);
scene.add(rim);

const clock = {value:0};
// Additive, feathered light shafts approximate scattered light in the water.
const shafts=[];
const shaftGeo=new T.PlaneGeometry(1,1);
for(let i=0;i<9;i++) {
  const mat=new T.ShaderMaterial({transparent:true,depthWrite:false,side:T.DoubleSide,blending:T.AdditiveBlending,
    uniforms:{time:clock,phase:{value:i*1.73}},
    vertexShader:`varying vec2 strandUV;
      void main(){strandUV=uv;gl_Position=projectionMatrix*modelViewMatrix*vec4(position,1.);}`,
    fragmentShader:`uniform float time,phase; varying vec2 strandUV;
      void main(){float y=strandUV.y, x=(strandUV.x-.5+(1.-y)*.16)/(1.08-.73*y);
        float feather=exp(-x*x*34.); float fade=sin(y*3.14159)*smoothstep(0.,.48,y);
        float flicker=.73+.27*sin(time*.71+phase+y*6.);
        gl_FragColor=vec4(.25,.73,1.,.16*feather*fade*flicker);}`});
  const mesh=new T.Mesh(shaftGeo,mat);
  mesh.position.set(-16+i*3.2,11,-17+5*Math.sin(i*1.25));
  mesh.scale.set(5+(i%3)*2,28,1); scene.add(mesh); shafts.push(mesh);
}
const flow = {value:.35};
const floorY = (x,z) => -.7+.37*Math.sin(x*.29+z*.08)+.41*Math.cos(z*.35-x*.11)+.13*Math.sin(x*.95+z*.62);
const floorGeo = new T.PlaneGeometry(160,160,144,144).rotateX(-Math.PI/2);
const fp = floorGeo.attributes.position;
for(let i=0;i<fp.count;i++) fp.setY(i,floorY(fp.getX(i),fp.getZ(i)));
floorGeo.computeVertexNormals();
const sand = new T.MeshStandardMaterial({color:'#163449',roughness:.89});
sand.onBeforeCompile = s => {
  s.uniforms.time=clock;
  s.vertexShader='varying vec3 reefPos;\n'+s.vertexShader.replace('#include <begin_vertex>','#include <begin_vertex>\nreefPos=position;');
  s.fragmentShader='uniform float time; varying vec3 reefPos;\n'+s.fragmentShader.replace('#include <color_fragment>',`#include <color_fragment>
    vec2 p=reefPos.xz;
    float a=sin(p.x*2.7+p.y*.9+sin(p.y*2.-time*.4)*1.6+time*.48);
    float b=sin(p.y*3.7-p.x*.8+cos(p.x+time*.55)*1.4);
    float lace=pow(max(0.,1.-abs(a+b)*.83),10.);
    float grain=fract(sin(dot(p,vec2(79.1,139.7)))*43758.54);
    diffuseColor.rgb*= .62+.21*grain+lace*(.28+.22*sin(p.x*.52+p.y*.19));`);
};
const floor = new T.Mesh(floorGeo,sand);
scene.add(floor);

// Parametric membranes, with separate perimeter ribs where silhouettes matter.
function surface(rows,cols,sample) {
  const xyz=[], uv=[], faces=[];
  for(let i=0;i<=rows;i++) for(let j=0;j<=cols;j++) {
    const u=i/rows,v=j/cols;
    xyz.push(...sample(u,v)); uv.push(v,u);
    if(i && j) { const k=i*(cols+1)+j; faces.push(k,k-1,k-cols-2,k,k-cols-2,k-cols-1); }
  }
  const g=new T.BufferGeometry();
  g.setAttribute('position',new T.Float32BufferAttribute(xyz,3));
  g.setAttribute('uv',new T.Float32BufferAttribute(uv,2));
  g.setIndex(faces); g.computeVertexNormals(); return g;
}
const strand = (points,r=.035) => new T.TubeGeometry(new T.CatmullRomCurve3(points),Math.max(8,points.length*2),r,5,false);
const glow = (color,energy=.8) => new T.MeshStandardMaterial({color,emissive:color,emissiveIntensity:energy,roughness:.42,side:T.DoubleSide});
const membrane = (color,opacity) => new T.MeshStandardMaterial({color,emissive:color,emissiveIntensity:.49,transparent:true,opacity,depthWrite:false,side:T.DoubleSide,roughness:.31});
const corals=[], rocks=[];
const palette=['#30d5b9','#fb729a','#ad77f6','#ffd286','#58bfea'];
function fan(x,z,h,shade) {
  const root=new T.Group(), mat=glow(shade,.57), film=membrane(shade,.36), sprouts=[];
  root.position.set(x,floorY(x,z),z); root.rotation.y=range(-.88,.88);
  scene.add(root);
  const stalk = new T.Mesh(strand([V(),V(-.13,h*.29,.12),V(.04,h*.75,0),V(.1,h,.2)],h*.043),mat);
  root.add(stalk);
  for(let n=0;n<17;n++) {
    const side=n%2===0?1:-1, level=.17+n*.047;
    const end=h*(.68-.36*level)*range(.76,1.22), rise=h*(.18+.1*random());
    const center=u => V(side*end*u, rise*u+.12*h*Math.sin(u*2.5), h*.095*Math.sin(u*3.6+n));
    const sprout=new T.Group(); sprout.position.set(-.06,h*level,0); root.add(sprout);
    const shape=surface(15,7,(u,v)=> {
      const p=center(u), w=h*.092*Math.pow(Math.sin(Math.PI*u),.85)*(v-.5)*2;
      return [p.x,p.y+w*(.93+.18*Math.sin(u*44+v*2)),p.z+w*(.56*Math.sin(u*9+n)+(v-.5)*.7)];
    });
    sprout.add(new T.Mesh(shape,film));
    sprout.add(new T.Mesh(strand(Array.from({length:8},(_,k)=>center(k/7)),h*.009),mat));
    if(n>10) sprouts.push(sprout);
  }
  const coral={root,mat,film,sprouts,h,growth:range(.16,.67),fuel:0,phase:range(0,TAU)};
  corals.push(coral); return coral;
}
const showcase=fan(-5,2,4.1,palette[0]);
fan(5.8,-1.2,3.2,palette[1]); fan(-9,-6.7,4.9,palette[2]); fan(7.8,-9.8,5.2,palette[3]);
for(let i=0;i<24;i++) {
  const x=range(-26,26),z=range(-36,9);
  if(Math.abs(x)<5 && z>-13) continue;
  fan(x,z,range(1.05,3.5),palette[i%palette.length]);
}
const rockMat=new T.MeshStandardMaterial({color:'#203952',roughness:.94,flatShading:true});
for(let i=0;i<41;i++) {
  const x=range(-33,33),z=range(-44,10),r=range(.44,2.9);
  const g=new T.IcosahedronGeometry(r,2);
  const p=g.attributes.position;
  for(let k=0;k<p.count;k++) {
    const a=p.getX(k), b=p.getY(k), c=p.getZ(k);
    const f=.94+.19*Math.sin(a*4+c*2)*Math.cos(b*5-c*3);
    p.setXYZ(k,a*f,b*f*.62,c*f);
  }
  g.computeVertexNormals();
  const mesh=new T.Mesh(g,rockMat); mesh.position.set(x,floorY(x,z)-.31,z); scene.add(mesh);
  if(r>1.35) rocks.push({p:mesh.position,r:r*.87});
}

const bellMat=membrane('#f299eb',.42);
const vein=glow('#ffc3e9',1.5);
const tentacle=glow('#cb83ff',.78);
const bellShape=(u,v) => {
  const a=v*TAU,r=Math.sin(u*1.57)*(1+.073*Math.cos(a*10)*u*u);
  return [r*Math.cos(a), .8*Math.cos(u*1.69)+.056*Math.sin(a*10)*u*u, r*Math.sin(a)];
};
const bellGeo=surface(24,60,bellShape);
const rimGeo=strand(Array.from({length:61},(_,k)=>V(...bellShape(1,k/60))),.025);
const gillGeo=strand(Array.from({length:14},(_,k)=>V(...bellShape(k/13,0))),.016);
const jellies=Array.from({length:8},(_,i)=> {
  const root=new T.Group(), cap=new T.Group(), tails=[];
  root.add(cap); scene.add(root);
  cap.add(new T.Mesh(bellGeo,bellMat),new T.Mesh(rimGeo,vein));
  for(let n=0;n<10;n++) {
    const rib=new T.Mesh(gillGeo,vein); rib.rotation.y=-n*TAU/10; cap.add(rib);
    const points=new Float32Array(25*3);
    const geo=new T.BufferGeometry().setAttribute('position',new T.BufferAttribute(points,3).setUsage(T.DynamicDrawUsage));
    const tail=new T.Line(geo,new T.LineBasicMaterial({color:n%3?'#ca82f0':'#ffbaca',transparent:true,opacity:.68}));
    tail.frustumCulled=false; root.add(tail); tails.push({geo,points});
  }
  for(let n=0;n<4;n++) {
    const arm=new T.Mesh(surface(17,6,(u,v)=> {
      const a=u*8+n*TAU/4, r=.22+.16*u+(v-.5)*.15*Math.sin(u*Math.PI);
      return [Math.cos(a)*r,-u*1.6,Math.sin(a)*r];
    }),tentacle); root.add(arm);
  }
  root.scale.setScalar(i===0?1.65:range(.65,1.22));
  return {root,cap,tails,base:i===0?V(3.3,6.7,-1.7):V(range(-18,18),range(3.4,10),range(-27,-5)),phase:range(0,TAU),boost:0};
});

const fishGeo=surface(16,12,(u,v)=> {
  const a=v*TAU,r=Math.pow(Math.sin(u*Math.PI),.72)*(1.2-u*.63);
  return [.71-u*1.22,Math.sin(a)*r*.23,Math.cos(a)*r*.136];
});
const finGeo=surface(11,8,(u,v)=> {
  const w=(v-.5)*2;
  return [-.29-u*(.38+.16*Math.abs(w)),w*u*.29,Math.sin(w*3)*u*.028];
});
const finsTop=surface(10,6,(u,v)=>[.25-u*.67, .11+Math.sin(u*Math.PI)*(.13+v*.22),.065*(v-.5)]);
const fishPaint=glow('#6de7e0',.28);
fishPaint.onBeforeCompile = s => {
  s.uniforms.time=clock;
  s.vertexShader='uniform float time; varying vec3 body;\n'+s.vertexShader.replace('#include <begin_vertex>',`#include <begin_vertex>
    body=position;
    transformed.z+=pow(max(0.,.61-position.x),1.7)*sin(time*13.+instanceMatrix[3].x*1.6+position.x*4.)*.16;`);
  s.fragmentShader='varying vec3 body;\n'+s.fragmentShader.replace('#include <emissivemap_fragment>',`#include <emissivemap_fragment>
    float stripe=exp(-abs(body.y + .026*sin(8.*body.x))*105.);
    float eye=exp(-length(vec2(body.x-.46,body.y-.045))*110.);
    totalEmissiveRadiance+=vec3(.09,1.1,.89)*stripe+vec3(1.8,1.4,.68)*eye;`);
};
const flock=Array.from({length:118},(_,i)=> {
  const school=i%2;
  return {p:V(range(-5,5)+(school?-7:3),range(2.2,6.7),range(-6,4)-(school?6:0)),v:V(range(.4,1.3),range(-.2,.2),range(-.8,.8)),a:V(),size:range(.31,.67),school};
});
const fishMeshes=[fishGeo,finGeo,finsTop].map(geo=> {
  const mesh=new T.InstancedMesh(geo,fishPaint,flock.length);
  mesh.frustumCulled=false; mesh.instanceMatrix.setUsage(T.DynamicDrawUsage);
  flock.forEach((f,i)=>mesh.setColorAt(i,new T.Color(f.school?'#94a9ff':'#65ffcf').multiplyScalar(range(.7,1.18))));
  scene.add(mesh); return mesh;
});

function pointCloud(count,color,opacity) {
  const positions=new Float32Array(count*3), sizes=new Float32Array(count);
  for(let i=0;i<count;i++) sizes[i]=range(.17,1);
  const geo=new T.BufferGeometry().setAttribute('position',new T.BufferAttribute(positions,3).setUsage(T.DynamicDrawUsage)).setAttribute('size',new T.BufferAttribute(sizes,1));
  const mat=new T.ShaderMaterial({transparent:true,depthWrite:false,blending:T.AdditiveBlending,uniforms:{color:{value:new T.Color(color)},alpha:{value:opacity},time:clock},
    vertexShader:`attribute float size; uniform float time; varying float intensity;
      void main(){vec4 p=modelViewMatrix*vec4(position,1.); intensity=(.54+.46*sin(time*1.7+position.x*4.))*exp(-length(p.xyz)*.023); gl_PointSize=clamp((26.+size*150.)/-p.z,1.,48.); gl_Position=projectionMatrix*p;}`,
    fragmentShader:`uniform vec3 color; uniform float alpha; varying float intensity;
      void main(){float d=length(gl_PointCoord-.5)*2.; float core=exp(-d*d*30.); float halo=pow(max(0.,1.-d),2.5); gl_FragColor=vec4(color*(.7+core),alpha*intensity*(core+.45*halo));
      #include <colorspace_fragment>
    }`});
  const points=new T.Points(geo,mat); points.frustumCulled=false; scene.add(points); return {geo,positions};
}
const snow=pointCloud(1550,'#60d4ec',.65);
const drifters=Array.from({length:1550},()=>V(range(-37,37),range(.2,17),range(-49,23)));
const feeding=pointCloud(210,'#ffd498',1);
const halo=pointCloud(corals.length+jellies.length,'#91efff',.75);
const pellets=[];
const pulses=[];
const pulseRing=new T.RingGeometry(.96,1,80).rotateX(-Math.PI/2);
let fed=0, paused=matchMedia('(prefers-reduced-motion: reduce)').matches, strong=false, selected=0, transition=null;
let noteUntil=0;
const status=$('#status');
const help='Drag to orbit · Scroll to dive · Tap the reef to feed locally';
function note(text) { status.textContent=text; noteUntil=clock.value+4.5; }
function feed(where) {
  if(paused) {note('Resume the dive to release food.');return;}
  const point=where.clone();
  point.x=T.MathUtils.clamp(point.x,-24,24); point.z=T.MathUtils.clamp(point.z,-33,12);
  point.y=T.MathUtils.clamp(point.y,floorY(point.x,point.z)+1.3,10);
  const ring=new T.Mesh(pulseRing,new T.MeshBasicMaterial({color:'#ffcf89',transparent:true,opacity:.8,depthWrite:false,side:T.DoubleSide,blending:T.AdditiveBlending}));
  ring.position.copy(point); scene.add(ring);
  pulses.push({ring,age:0});
  if(pulses.length>6) removePulse(pulses.shift());
  for(let i=0;i<45;i++) pellets.push({p:point.clone().add(V(range(-1,1),range(-.45,.45),range(-1,1))),life:range(12,20)});
  if(pellets.length>210) pellets.splice(0,pellets.length-210);
  fed++; $('#count').textContent=String(fed).padStart(2,'0');
  note('Food released · Watch the shoal turn and nearby fans open');
}
function removePulse(pulse) {scene.remove(pulse.ring);pulse.ring.material.dispose();}
const dummy=new T.Object3D(), heading=V(1,0,0), sum=V(), align=V(), repel=V(), diff=V(), goal=V(), centroid=V();
function school(dt,t) {
  for(const f of flock) {
    sum.set(0,0,0);align.set(0,0,0);repel.set(0,0,0);
    let n=0;
    for(const other of flock) {
      if(other===f) continue;
      diff.subVectors(other.p,f.p);
      const d=diff.lengthSq();
      if(d<1.25) repel.addScaledVector(diff,-1.24/(d+.095));
      if(d<18 && f.school===other.school) {sum.add(other.p);align.add(other.v);n++;}
    }
    f.a.copy(repel);
    if(n) f.a.addScaledVector(sum.divideScalar(n).sub(f.p),.51).addScaledVector(align.divideScalar(n).sub(f.v),.75);
    const phase=t*.22+f.school*3;
    goal.set((f.school?-5:2)+6*Math.cos(phase),4.2+1.15*Math.sin(phase*1.4),-3-6*f.school+5*Math.sin(phase));
    f.a.addScaledVector(goal.sub(f.p),.29);
    let closest=117, food=null;
    for(const pellet of pellets) {const d=pellet.p.distanceToSquared(f.p); if(d<closest) {food=pellet;closest=d;}}
    if(food) {
      f.a.addScaledVector(goal.subVectors(food.p,f.p),.91);
      if(closest<.19) food.life=0;
    }
    for(const j of jellies) {
      diff.subVectors(f.p,j.root.position);
      const d=diff.length();
      if(d<3.2) {f.a.addScaledVector(diff,(3.2-d)*2.7/(d+.1)); if(d<2.65) j.boost=Math.max(j.boost,.72);}
    }
    for(const {p,r} of rocks) {
      diff.subVectors(f.p,p);
      const d=diff.length(); if(d<r+1.2) f.a.addScaledVector(diff,(r+1.2-d)*2.1/(d+.15));
    }
    const bottom=floorY(f.p.x,f.p.z)+1.18;
    if(f.p.y<bottom) f.a.y+=(bottom-f.p.y)*6;
    f.a.x+=flow.value*.93;
  }
  flock.forEach((f,i)=> {
    f.v.addScaledVector(f.a,dt).clampLength(.6,3.7);
    f.p.addScaledVector(f.v,dt);
    dummy.position.copy(f.p); dummy.quaternion.setFromUnitVectors(heading,diff.copy(f.v).normalize());
    dummy.scale.setScalar(f.size); dummy.updateMatrix();
    for(const mesh of fishMeshes) mesh.setMatrixAt(i,dummy.matrix);
  });
  for(const mesh of fishMeshes) mesh.instanceMatrix.needsUpdate=true;
}

function jellyMotion(dt,t) {
  for(const j of jellies) {
    j.boost=Math.max(0,j.boost-dt*.65);
    const s=t*.61+j.phase, beat=s*2.55;
    j.root.position.copy(j.base).add(diff.set(Math.sin(s*.58)*1.42+flow.value*.73,Math.sin(s)*.73+Math.sin(beat)*.16,Math.cos(s*.65)*1.35));
    j.root.rotation.set(.15*Math.cos(s*.65),s*.2,.14*Math.cos(s*.58));
    const bell=.91+.15*Math.sin(beat)-j.boost*.13;
    j.cap.scale.set(bell,1.07-.23*Math.sin(beat)+j.boost*.17,bell);
    j.tails.forEach(({points,geo},n)=>{
      const a=n*TAU/10;
      for(let k=0;k<25;k++) {
        const u=k/24, bend=Math.sin(beat-u*5+n*.65)*u;
        points[k*3]=Math.cos(a)*(bell*(1+.073)-u*.39)+bend*.33+flow.value*u*u;
        points[k*3+1]=-u*(2.25+.28*Math.sin(n*2))-.065;
        points[k*3+2]=Math.sin(a)*(bell*(1+.073)-u*.39)+Math.cos(s-u*5+n)*u*.38;
      }
      geo.attributes.position.needsUpdate=true;
    });
  }
}
function ecology(dt,t) {
  for(let i=pellets.length-1;i>=0;i--) {
    const mote=pellets[i], p=mote.p;
    mote.life-=dt; p.x+=dt*flow.value*.88; p.z+=dt*.18*Math.sin(t*.72+p.x); p.y-=dt*.2;
    if(mote.life>0) for(const c of corals) {
      const d=Math.hypot(p.x-c.root.position.x,p.z-c.root.position.z);
      if(d<c.h*.52 && p.y<c.root.position.y+c.h && p.y>=c.root.position.y-.18) {c.fuel=Math.min(1,c.fuel+.11);mote.life=0;break;}
    }
    if(mote.life<=0 || p.y<floorY(p.x,p.z)) pellets.splice(i,1);
  }
  corals.forEach((c,i)=>{
    c.growth=Math.min(1,c.growth+dt*(.0018+c.fuel*.097)); c.fuel=Math.max(0,c.fuel-dt*.12);
    c.root.rotation.z=.036*Math.sin(t*1.3+c.phase)+flow.value*.115;
    c.mat.emissiveIntensity=.49+.16*Math.sin(c.phase+t*1.38)+c.fuel*.9;
    c.film.emissiveIntensity=.32+.22*Math.sin(c.phase+t*1.31)+c.fuel*.65;
    c.sprouts.forEach((branch,n)=>branch.scale.setScalar(T.MathUtils.smoothstep(c.growth,n*.116,.4+n*.116)));
    halo.positions.set([c.root.position.x,c.root.position.y+c.h*.84,c.root.position.z],i*3);
  });
  jellies.forEach((j,i)=>j.root.position.toArray(halo.positions,(i+corals.length)*3));
  halo.geo.attributes.position.needsUpdate=true;
  for(let i=0;i<210;i++) (pellets[i]?.p??offscreen).toArray(feeding.positions,i*3);
  feeding.geo.attributes.position.needsUpdate=true;
  for(let i=pulses.length-1;i>=0;i--) {
    const pulse=pulses[i]; pulse.age+=dt;
    if(pulse.age>2.1) {removePulse(pulse);pulses.splice(i,1);continue;}
    pulse.ring.scale.setScalar(.2+pulse.age*2.55); pulse.ring.material.opacity=.76*(1-pulse.age/2.1);
  }
  drifters.forEach((p,i)=>{
    p.x+=dt*(flow.value*.82+.22*Math.sin(t*.35+p.z)); p.y+=dt*.08*Math.sin(i+t*.75);p.z+=dt*.12*Math.sin(p.x*.29+t*.4);
    if(p.x>37) p.x=-37;
    p.toArray(snow.positions,i*3);
  });
  snow.geo.attributes.position.needsUpdate=true;
}
const offscreen=V(0,-300,0);
const viewButtons=[...document.querySelectorAll('[data-view]')];
viewButtons.forEach((button,i)=>button.addEventListener('click',()=>{
  selected=i;
  viewButtons.forEach((b,k)=>b.setAttribute('aria-pressed',String(k===i)));
  transition={eye:camera.position.clone(),target:controls.target.clone(),age:0};
}));
controls.addEventListener('start',()=>{transition=null;});
function feedView() {
  if(selected===2) return feed(showcase.root.position.clone().add(V(.1,showcase.h+.32,.16)));
  if(selected===1) return feed(jellies[0].root.position.clone().add(V(-1.5,-1,1)));
  centroid.set(0,0,0); for(const f of flock) if(!f.school) centroid.add(f.p);
  feed(centroid.divideScalar(flock.length/2));
}
$('#pulse').addEventListener('click',feedView);
$('#current').addEventListener('click',()=>{
  strong=!strong; const b=$('#current');
  b.textContent=strong?'Strong current':'Gentle current'; b.setAttribute('aria-pressed',String(strong));
  note(strong?'Current rising · Watch fans lean and food drift down-current':'Current easing · Watch the reef settle');
});
function showPause() {
  $('#pause').setAttribute('aria-pressed',String(paused)); $('#pause').textContent=paused?'Resume':'Pause';
}
showPause();
$('#pause').addEventListener('click',()=>{
  paused=!paused; showPause(); note(paused?'Simulation paused · You can still explore':help);
});
addEventListener('keydown',e=>{
  if(e.code==='Space' && !e.repeat && e.target===document.body) {e.preventDefault();feedView();}
});
const ray=new T.Raycaster(), mouse=new T.Vector2();
let down;
renderer.domElement.addEventListener('pointerdown',e=>{down=e.isPrimary?[e.clientX,e.clientY,e.pointerId]:null;});
renderer.domElement.addEventListener('pointercancel',()=>{down=null;});
renderer.domElement.addEventListener('pointerup',e=>{
  if(!down || down[2]!==e.pointerId || Math.hypot(e.clientX-down[0],e.clientY-down[1])>6 || e.button!==0) return;
  const bounds=renderer.domElement.getBoundingClientRect();
  mouse.set((e.clientX-bounds.left)/bounds.width*2-1,1-(e.clientY-bounds.top)/bounds.height*2);
  ray.setFromCamera(mouse,camera);
  const hit=ray.intersectObject(floor,false)[0];
  if(hit && hit.distance<65) feed(hit.point.add(V(0,2.45,0)));
});
function resize() {
  const {clientWidth:w,clientHeight:h}=$('#dive');
  renderer.setSize(w,h,false); camera.aspect=w/h; camera.updateProjectionMatrix();
}
addEventListener('resize',resize); resize();
jellyMotion(0,0); school(0,0); ecology(0,0);
let last=performance.now();
renderer.setAnimationLoop(now=>{
  const dt=Math.max(0,Math.min(.04,(now-last)/1000)); last=now;
  if(!paused) {
    const t=clock.value+=dt;
    flow.value=T.MathUtils.damp(flow.value,strong?1.85:.35,1.55,dt);
    jellyMotion(dt,t); school(dt,t); ecology(dt,t);
    if(noteUntil && t>noteUntil) {status.textContent=help;noteUntil=0;}
  }
  if(transition) {
    transition.age+=dt;
    const a=T.MathUtils.smoothstep(transition.age,0,1.15);
    camera.position.lerpVectors(transition.eye,shotEye(selected),a);
    controls.target.lerpVectors(transition.target,shots[selected][1],a);
    if(a===1) transition=null;
  }
  controls.update();
  for(const beam of shafts) {beam.rotation.y=Math.atan2(camera.position.x-beam.position.x,camera.position.z-beam.position.z);beam.rotation.z=-.37;}
  renderer.render(scene,camera);
});
