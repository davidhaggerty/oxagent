import * as T from '../../fixtures/harmonic-wonderland-v3/vendor/three.module.js';
import {sin,cos,PI,TAU,abs,hypot,clamp,group,mesh,seeded} from './geometry.mjs';
import {loadVita} from '../../fixtures/harmonic-wonderland-v3/avatar/vita.mjs';
import {height,wetAt,regions,regionAt,scenery,crownPosition} from './scenery.mjs';
import {Score} from './score.mjs';
import {arrangements,beatAt} from './harmony.mjs';

const $ = id => document.getElementById(id);
const canvas = document.querySelector('canvas'), events = new AbortController();
const listen = (node,event,fn,options) => node.addEventListener(event,fn,{...options,signal:events.signal});
const renderer = new T.WebGLRenderer({canvas,antialias:true,powerPreference:'high-performance'});
renderer.outputColorSpace=T.SRGBColorSpace;
renderer.toneMapping=T.ACESFilmicToneMapping; renderer.toneMappingExposure=1.19;
const scene=new T.Scene(), camera=new T.PerspectiveCamera(51,1,.075,205);
scene.fog=new T.FogExp2('#776984',.027);
const hemi=new T.HemisphereLight('#ffe3cf','#515175',1.87), sun=new T.DirectionalLight('#ffdfb8',2.4), rim=new T.DirectionalLight('#9edcda',.84);
sun.position.set(-26,31,-22);rim.position.set(14,9,18);scene.add(hemi,sun,rim);
const player=await loadVita(scene);
const world=scenery(scene), score=new Score();
const shadowMat=new T.ShaderMaterial({transparent:true,depthWrite:false,uniforms:{strength:{value:.48}},
 vertexShader:'varying vec2 v;void main(){v=uv;gl_Position=projectionMatrix*modelViewMatrix*vec4(position,1.);}',
 fragmentShader:'varying vec2 v;uniform float strength;void main(){gl_FragColor=vec4(.10,.027,.16,(1.-smoothstep(.02,.50,length(v-.5)))*strength);}'});
const shadow=mesh(scene,new T.PlaneGeometry(1.75,1.5),shadowMat);shadow.rotation.x=-PI/2;
const flare=new T.PointLight('#ffd295',0,19,1.65);flare.position.set(0,4,-44);scene.add(flare);
const rayGroup=group(scene,0,height(...crownPosition)+.3,-44), rays=[];
for(let i=0;i<10;i++){
  const m=new T.MeshBasicMaterial({color:i%2?'#fd96e9':'#8fffe4',transparent:true,opacity:0,depthWrite:false,blending:T.AdditiveBlending,side:T.DoubleSide});
  const geo=new T.CylinderGeometry(.045,.16,12,8,1,true), node=mesh(rayGroup,geo,m);rays.push(node);
}
const ribbons=Array.from({length:5},(_,i)=>{
  const geometry=new T.BufferGeometry(), positions=new T.Float32BufferAttribute(new Float32Array(192*3),3).setUsage(T.DynamicDrawUsage);
  geometry.setAttribute('position',positions);
  const m=new T.LineBasicMaterial({color:['#ffe27b','#ffc5eb','#6affea','#a8b9ff','#fd9bee'][i],transparent:true,depthWrite:false,blending:T.AdditiveBlending});
  const node=new T.Line(geometry,m);node.frustumCulled=false;rayGroup.add(node);return {node,positions};
});
const crownPetals=Array.from({length:3},(_,band)=>{
  const geometry=new T.BufferGeometry(), positions=new T.Float32BufferAttribute(new Float32Array(257*3),3).setUsage(T.DynamicDrawUsage);
  geometry.setAttribute('position',positions);
  const layers=['#ff7dc9','#a981ff','#72ffe3'];
  const material=new T.LineBasicMaterial({color:layers[band],transparent:true,depthWrite:false,blending:T.AdditiveBlending});
  const node=new T.LineLoop(geometry,material);node.frustumCulled=false;rayGroup.add(node);return {node,positions};
});
const tint=new T.Color(), targetTint=new T.Color();
const pulseGeo=new T.RingGeometry(.92,1,72);pulseGeo.rotateX(-PI/2);
const pulses=Array.from({length:22},()=>{
  const material=new T.MeshBasicMaterial({transparent:true,depthWrite:false,blending:T.AdditiveBlending,side:T.DoubleSide});
  const node=mesh(scene,pulseGeo,material);node.visible=false;return {node,age:0};
});
const sparkCount=480, sparkPositions=new Float32Array(sparkCount*3), sparkColors=new Float32Array(sparkCount*3);
const sparkGeo=new T.BufferGeometry();
sparkGeo.setAttribute('position',new T.BufferAttribute(sparkPositions,3).setUsage(T.DynamicDrawUsage));
sparkGeo.setAttribute('color',new T.BufferAttribute(sparkColors,3).setUsage(T.DynamicDrawUsage));
const sparks=new T.Points(sparkGeo,new T.ShaderMaterial({transparent:true,vertexColors:true,depthWrite:false,blending:T.AdditiveBlending,
  vertexShader:'varying vec3 tint;void main(){tint=color;vec4 v=modelViewMatrix*vec4(position,1.);gl_Position=projectionMatrix*v;gl_PointSize=clamp(49./-v.z,1.,9.);}',
  fragmentShader:'varying vec3 tint;void main(){gl_FragColor=vec4(tint,1.-smoothstep(.08,.5,length(gl_PointCoord-.5)));}'}));
sparks.frustumCulled=false;scene.add(sparks);
const particles=Array.from({length:sparkCount},()=>({life:0})), lightColor=new T.Color();
const links=Array.from({length:10},()=>{
  const pos=new T.Float32BufferAttribute(new Float32Array(72),3), geo=new T.BufferGeometry();geo.setAttribute('position',pos);
  const node=new T.Line(geo,new T.LineBasicMaterial({color:'#d3b6ff',transparent:true,blending:T.AdditiveBlending,depthWrite:false}));
  node.visible=false;node.frustumCulled=false;scene.add(node);return {node,pos};
});
const keys=new Set(), seals=[false,false,false], p={x:0,y:0,z:9,vx:0,vz:0,vy:0,ground:true,face:PI};
const aim=new T.Vector3(), snap=new T.Vector3(), cameraTarget=new T.Vector3();
function walkHeight(x,z){
  const radius=hypot(x,z+44), base=height(x,z);
  for(let i=3;i>=0;i--)if(radius<3.45-i*.57)return Math.max(base,height(...crownPosition)+i*.13+.075);
  return base;
}
const step=1/60, difference=(a,b)=>Math.atan2(sin(a-b),cos(a-b));
let t, stride, tempo, clock, lastTick, area, movement, harmony, finale, finaleStart, finaleDone, pending, energy, meter, random, pulseIndex, waveIndex, particleIndex, linkIndex;
let audioOffset=0;
let tour=false, tourIndex=0, yaw, pitch, zoom, jump=false, use=false, activePointer=null;
let pointerX=0, pointerY=0;
let frame=0, lastFrame=null, accumulator=0, disposed=false, busy=false;

// Each shot shares the player's input path; the tour never teleports or grants motifs.
const itinerary=[
  {x:-1.08,z:7.25,yaw:1.14,hold:2.7}, {x:-1.4,z:3,yaw:.14,hold:.5}, {x:-1,z:-2,yaw:.31,hold:.4},
  {x:-7,z:-9,yaw:.55,hold:.5}, {x:-9.1,z:-11.4,yaw:.84,hold:.3}, {x:-10,z:-12,yaw:.72,jump:true,hold:.9},
  {x:-13,z:-16,yaw:-.51,hold:1.2}, {x:-11,z:-20,yaw:-.28,hold:.4}, {x:-5,z:-24,yaw:-1.14,hold:.4},
  {x:2,z:-23,yaw:-1.57,hold:1.1}, {x:7,z:-25.9,yaw:-.82,hold:.8}, {x:12,z:-28.3,yaw:.25,hold:1.35},
  {x:9,z:-32,yaw:1.02,hold:.6}, {x:4,z:-36,yaw:.55,hold:.5}, {x:0,z:-42,yaw:.16,hold:1},
  {x:0,z:-43.4,yaw:.11,hold:15}
];
let hold=0, launched=false;
function setTour(state,complete=false){
  tour=state; $('demo').setAttribute('aria-pressed',String(state)); $('demo').textContent=state?'Exit tour':'Play tour';
  $('status').textContent=state?'Cinematic tour · WASD to take over':complete?'Tour complete · Play tour to replay.':'';
}
function setArea(next){
  area=next; const region=regions[area];
  $('chapter').textContent=`0${area+1} / 04`; $('region').textContent=region.name; $('hint').textContent=region.hint;
  $('chapter').style.color=region.color;
}
function reset(){
  t=0;stride=0;tempo=arrangements[0].bpm;clock=0;lastTick=-1;energy=0;meter=0;harmony=0;movement=0;audioOffset=0;random=seeded(374007);finale=-1;finaleStart=-1;finaleDone=false;pending=[];
  tint.set(regions[0].color);showScore(0);
  pulseIndex=waveIndex=particleIndex=linkIndex=0;tourIndex=0;hold=0;launched=false;
  yaw=-.22;pitch=.27;zoom=6.0;accumulator=0;lastFrame=null;
  keys.clear();jump=use=false;seals.fill(false); score.clear();score.tempo(tempo);
  Object.assign(p,{x:0,z:9,y:height(0,9),face:PI,vx:0,vz:0,vy:0,ground:true});
  player.root.position.set(p.x,p.y,p.z);player.root.rotation.y=p.face;player.reset();
  for(const o of world.instruments){o.angle=o.av=o.flash=0;o.stamp=-99;}
  for(const pulse of pulses)pulse.node.visible=false;
  for(const link of links)link.node.visible=false;
  for(const particle of particles)particle.life=0;
  for(const wave of world.water.waves.value)wave.set(0,0,-99,0);
  for(let i=0;i<seals.length;i++)$('seal'+i).classList.remove('lit');
  setArea(0);setTour(false);updateCamera(1,true);
}
function unlock(i){
  if(seals[i])return;
  seals[i]=true;$('seal'+i).classList.add('lit');
  $('hint').textContent=seals.every(Boolean)?'The Crown is listening. Follow the gold arches.':`${['Petal','Tide','Glass'][i]} motif collected.`;
}
function shock(x,y,z,color,size,strength){
  const pulse=pulses[pulseIndex++%pulses.length];pulse.age=0;pulse.size=size;pulse.strength=strength;
  pulse.node.position.set(x,y+.055,z);pulse.node.material.color.set(color);pulse.node.material.opacity=.7;pulse.node.scale.setScalar(.13);pulse.node.visible=true;
  lightColor.set(color);
  for(let i=0;i<Math.round(9+strength*15);i++){
    const a=random()*TAU,v=.5+random()*3*strength,particle=particles[particleIndex++%sparkCount];
    Object.assign(particle,{x,y:y+.18,z,vx:cos(a)*v,vz:sin(a)*v,vy:1+random()*2.7,life:.51+random()*.75,r:lightColor.r,g:lightColor.g,b:lightColor.b});
  }
}
function play(kind,x,z,degree,strength,size=1,octave=0){
  const dx=x-p.x,dz=z-p.z;
  score.play(kind,{degree,region:harmony,strength,size,octave,offset:audioOffset,distance:hypot(dx,dz),pan:(dx*cos(yaw)-dz*sin(yaw))*.12});
  energy=Math.min(1,energy+strength*.24);
}
function showScore(beat){
  const a=arrangements[harmony];
  $('key').textContent=`${a.name} · ${a.bpm} BPM`;
  for(const [i,pip] of Array.from($('meter').children).entries())pip.classList.toggle('active',i===beat);
}
function link(source,target){
  const l=links[linkIndex++%links.length];l.age=0;l.node.visible=true;
  for(let i=0;i<24;i++){
    const f=i/23;
    l.pos.setXYZ(i,T.MathUtils.lerp(source.x,target.x,f),T.MathUtils.lerp(source.y,target.y,f)+.6+sin(f*PI)*.9+sin(f*TAU*3)*.14,T.MathUtils.lerp(source.z,target.z,f));
  }
  l.pos.needsUpdate=true;
}
function strike(o,impulse,depth=0){
  if(t-o.stamp<.54)return;
  o.stamp=t;o.av+=impulse*(o.kind==='cap'?-3.8:4.5)*(p.x<o.x?1:-1);o.flash=1;
  play(o.kind,o.x,o.z,o.degree,impulse,o.size,o.kind==='cap'?-1:o.kind==='crystal'||o.kind==='petal'?1:0);
  const surface=(o.kind==='cap'?1.08*o.size:o.kind==='petal'?.93*o.size:o.kind==='bell'?1.31:.78)+o.y;
  shock(o.x,surface,o.z,o.color,o.size*1.45,impulse);
  if(depth===0){
    if(o.kind==='petal')unlock(0);
    if(o.kind==='cap')unlock(1);
    if(o.kind==='crystal')unlock(2);
  }
  if(o.kind==='crystal'&&depth<2){
    const neighbor=world.instruments.find(n=>n.kind==='crystal'&&n!==o&&t-n.stamp>.9&&hypot(n.x-o.x,n.z-o.z)<4&& !pending.some(e=>e.o===n));
    if(neighbor){pending.push({o:neighbor,when:Math.floor(clock*2+1)/2,impulse:impulse*.67,depth:depth+1});link(o,neighbor);}
  }
}
function splash(velocity){
  const force=clamp(velocity*.14,.25,.86);
  const v=world.water.waves.value[waveIndex++%8];v.set(p.x,p.z,t,force);
  shock(p.x,-.42,p.z,'#74fff3',1.8,force);play('water',p.x,p.z,Math.floor(stride)%5,force,1,1);
  unlock(1);
}
function startFinale(){
  if(finale>=0||finaleDone)return;
  if(!seals.every(Boolean)){$('hint').textContent='The Crown needs all three motifs: Petal, Tide and Glass.';return;}
  finale=t;finaleStart=Math.ceil(clock/4)*16;$('hint').textContent='Overtone bloom · The garden plays your motifs back.';
}
function updateFinale(tick,onTick){
  if(finale<0)return 0;
  const index=tick-finaleStart;
  if(index<0)return .14*Math.min(1,(t-finale)*2);
  if(index>=64){finale=-1;finaleDone=true;$('hint').textContent='The garden remembers your score. Reset to play another.';return 0;}
  const lift=clamp(index/7+.18,0,1)*clamp((64-index)/10,0,1);
  if(onTick && [0,2,4,7,8,11,12,14].includes(index%16)){
    const i=Math.floor(index/16)*8+[0,2,4,7,8,11,12,14].indexOf(index%16), a=i*2.4, r=1.7+i*.34,x=sin(a)*r,z=-44+cos(a)*r;
    shock(x,height(x,z)+.08,z,['#ffd77c','#81ffe3','#e289ff'][i%3],3.1,1);
    shock(0,2.4,-44,'#ffb5df',1.8,1);
    const line=[0,2,3,4,5,4,2,1];
    play(i%4===0?'bell':i%3===0?'petal':'crystal',x,z,line[i%8],.86,1,i>=16?1:0);
    if(index%4===0)for(const o of world.instruments)if(o.kind==='bell'){o.av+=4*cos(i+o.degree);o.flash=.9;}
  }
  return lift;
}
function guide(){
  const shot=itinerary[tourIndex];if(!shot)return {dx:0,dz:0};
  const dx=shot.x-p.x,dz=shot.z-p.z,d=hypot(dx,dz);
  const orbit=tourIndex===0 ? .72*sin(Math.min(1,hold/2.7)*PI) : tourIndex===15 ? hold*.17 : 0;
  yaw+=difference(shot.yaw+orbit,yaw)*.032;
  pitch+=( (tourIndex===0?.215:tourIndex===15?.35:.31) -pitch)*.036;
  zoom+=((tourIndex===0?3.4:tourIndex===15?10.4:5.7)-zoom)*.044;
  if(shot.jump&&d<2.2&&!launched&&p.ground){launched=true;jump=true;}
  if(d<.67){
    if(hold===0 && shot.hold>.7)use=true;
    hold+=step;
    if(hold>=shot.hold){hold=0;launched=false;if(++tourIndex>=itinerary.length)setTour(false,true);}
    if(tourIndex===0&&hold>0) p.face+=difference(yaw+.08,p.face)*.13;
    return {dx:0,dz:0};
  }
  const speed=Math.min(tourIndex===0?2.55:5.1,1.6+d*1.7);
  return {dx:dx/d*speed,dz:dz/d*speed};
}
function input(){
  if(tour)return guide();
  const front=Number(keys.has('KeyW')||keys.has('ArrowUp'))-Number(keys.has('KeyS')||keys.has('ArrowDown'));
  const side=Number(keys.has('KeyD')||keys.has('ArrowRight'))-Number(keys.has('KeyA')||keys.has('ArrowLeft'));
  const speed=(keys.has('ShiftLeft')||keys.has('ShiftRight')?6.65:3.75)/Math.max(1,hypot(front,side));
  return {dx:(side*cos(yaw)-front*sin(yaw))*speed,dz:(-side*sin(yaw)-front*cos(yaw))*speed};
}
function move(){
  const {dx,dz}=input(), before=hypot(p.vx,p.vz), friction=wetAt(p.x,p.z)?.088:.14;
  p.vx+=(dx-p.vx)*friction;p.vz+=(dz-p.vz)*friction;
  const speed=hypot(p.vx,p.vz), intended=hypot(dx,dz);movement=speed;
  if(intended>.1)p.face+=difference(Math.atan2(dx,dz),p.face)*.18;
  p.x=clamp(p.x+p.vx*step,-25,25);p.z=clamp(p.z+p.vz*step,-51,13);
  const floor=walkHeight(p.x,p.z), wet=wetAt(p.x,p.z,floor);
  if(jump&&p.ground){p.vy=wet?6.6:7.05;p.ground=false;if(wet)splash(4.0);}
  jump=false;
  const previousY=p.y;
  if(!p.ground){p.vy-=19.5*step;p.y+=p.vy*step;}
  else p.y=floor;
  let nearest=null, close=2.6;
  for(const o of world.instruments){
    const d=hypot(p.x-o.x,p.z-o.z), contact=d<o.radius+.29;
    if(d<close){nearest=o;close=d;}
    if(o.kind==='cap'){
      const top=o.y+1.14*o.size+.1*o.angle;
      if(contact&&!p.ground&&p.vy<0&&p.y<=top&&previousY>=top){
        strike(o,clamp(abs(p.vy)*.14,.45,1));p.y=top;p.vy=7.4+o.size*1.23;
      }
    }else if(contact&&p.y<o.y+1.55&&(speed>.32||o.kind==='bell')){
      strike(o,clamp(speed*.16,.32,1));
      if(o.kind==='crystal'&&d>.04){const repulse=.036*(o.radius+.29-d);p.x+=(p.x-o.x)/d*repulse;p.z+=(p.z-o.z)/d*repulse;}
    }
  }
  if(!p.ground&&p.y<=floor){
    const velocity=abs(p.vy);p.ground=true;p.y=floor;p.vy=0;
    if(wet)splash(velocity);else if(velocity>3){shock(p.x,floor,p.z,regions[area].color,.95,.47);play('step',p.x,p.z,0,.65);}
  }
  if(use){
    if(hypot(p.x,p.z+44)<3.7)startFinale();
    else if(nearest)strike(nearest,.77);
    else if(wet)splash(4.5);
    use=false;
  }
  if(hypot(p.x,p.z+44)<2.55&&seals.every(Boolean))startFinale();
  const s0=Math.floor(stride/PI);
  stride+=speed*step*4.15;
  if(p.ground&&speed>.42&&Math.floor(stride/PI)>s0){
    if(wet)splash(speed);else{play(area>=2?'grit':'step',p.x,p.z,area,speed*.057);if(speed>4.7)shock(p.x,floor,p.z,regions[area].color,.58,.21);}
  }
  player.root.position.set(p.x,p.y+(wet&&p.ground?.085:0),p.z);player.root.rotation.y=p.face;
  player.pose(t,step,stride,clamp(speed/5.7,0,1),!p.ground,p.vy,(speed-before)/step);
  shadow.position.set(p.x,Math.max(wet?-.407:floor+.013,floor+.013),p.z);shadowMat.uniforms.strength.value=.53/(1+Math.max(0,p.y-floor));
}
function updateCamera(dt,synchronous=false){
  const focus=tour&&tourIndex===15?2.7:zoom<4?1.32:1.22;
  const target=cameraTarget.set(p.x,p.y+focus,p.z);
  const length=cos(pitch)*zoom;
  snap.set(p.x+sin(yaw)*length,target.y+sin(pitch)*zoom,p.z+cos(yaw)*length);
  snap.y=Math.max(snap.y,height(snap.x,snap.z)+.69);
  if(synchronous){camera.position.copy(snap);aim.copy(target);}else{
    camera.position.lerp(snap,1-Math.exp(-dt*9));aim.lerp(target,1-Math.exp(-dt*11));
  }
  camera.lookAt(aim);
}
function animateWorld(lift){
  tint.lerp(targetTint.set(regions[harmony].color),.022);
  world.skyUniforms.time.value=t;world.skyUniforms.lift.value=lift;world.skyUniforms.pulse.value=meter;world.skyUniforms.tint.value.copy(tint);
  world.trailLights.time.value=t;world.trailLights.beat.value=clock;world.trailLights.tint.value.copy(tint);world.trailLights.pulse.value=meter;
  world.wind.wind.value=t;world.wind.actor.value.set(p.x,p.z);world.wind.beat.value=.62*energy+.55*meter;
  world.water.time.value=t;world.motes.time.value=t;world.motes.beat.value=energy;world.motes.lift.value=lift;
  for(const o of world.instruments){
    const {kind,pivot}=o;
    const force=kind==='bell'?12:kind==='cap'?32:23, drag=kind==='bell'?1.4:4.3;
    o.av+=(-force*o.angle-drag*o.av)*step;o.angle+=o.av*step;o.flash*=.943;
    const wind=.033*sin(t*(1.6+o.degree*.023)+o.x);
    if(kind==='cap')pivot.scale.set(1-o.angle*.33,1+o.angle,1-o.angle*.33);
    else {pivot.rotation.z=o.angle+wind;pivot.rotation.x=wind*(kind==='bell'?.8:1.46);}
    if(kind==='crystal')pivot.position.y=o.flash*.14;
  }
  for(const {node,pairs,x,z,a} of world.wings){
    node.position.set(x+sin(t*.8+a)*2.4,1.25+.68*cos(t*1.36+a)+lift*.9,z+cos(t*.81+a)*2.1);
    node.rotation.y=t*.81+a;
    for(let i=0;i<2;i++)pairs[i].rotation.z=(i?1:-1)*sin(t*15.3+a)*.96;
  }
  world.heart.position.y=3.19+.17*sin(t*1.6)+lift*1.52;world.heart.rotation.y=t*.35;
  world.rings.forEach((r,i)=>{r.rotation.x=i*.57+t*(.42+i*.064);r.rotation.y=i*.6+t*(.31-i*.054);r.position.y=lift*.12*(i-1);});
  flare.intensity=lift*95;
  for(let i=0;i<rays.length;i++){
    const a=i*TAU/rays.length+t*.72,r=1.9+lift*3.1,s=sin(a),c=cos(a),ray=rays[i];
    ray.visible=lift>0;ray.position.set(r*s,4.4+i*.14,r*c);ray.rotation.set(c*(.24+lift*.42),a,s*(.24+lift*.42));ray.material.opacity=lift*(.11+.08*sin(8*t+i));
  }
  crownPetals.forEach(({node,positions},band)=>{
    node.visible=lift>0;if(!node.visible)return;
    node.material.opacity=lift*(.46+meter*.45);
    for(let j=0;j<positions.count;j++){
      const a=j/positions.count*TAU, petal=cos(a*(5+band)), spin=clock*.24*(band%2?-1:1);
      const r=(2.3+band*1.46+(1.45+band*.56)*petal+meter*.73)*(.55+.45*lift);
      positions.setXYZ(j,cos(a+spin)*r,2.05+band*1.45+petal*(.75+band*.31)+sin(a*3+clock)*.39,sin(a+spin)*r);
    }
    positions.needsUpdate=true;
  });
  ribbons.forEach(({node,positions},i)=>{
    node.visible=lift>0;if(!node.visible)return;
    node.material.opacity=lift*(.30+energy*.53);
    for(let j=0;j<positions.count;j++){
      const u=j/(positions.count-1), a=u*TAU*2.45+i*TAU/5+t*.75;
      const r=.58+u*(9.2+energy*1.3)+sin(u*27-t*3.5+i)*.35;
      positions.setXYZ(j,sin(a)*r,.52+u*u*9.0+.56*sin(a*1.8+t*2),cos(a)*r);
    }
    positions.needsUpdate=true;
  });
  for(const effect of pulses) if(effect.node.visible){
    effect.age+=step;if(effect.age>1.29){effect.node.visible=false;continue;}
    effect.node.scale.setScalar(.13+effect.size*effect.age*2.7);
    effect.node.material.opacity=(1-effect.age/1.29)**2*(.34+.59*effect.strength);
  }
  for(const l of links) if(l.node.visible){l.age+=step;l.node.visible=l.age<.67;l.node.material.opacity=Math.max(0,1-l.age/.67);}
  for(let i=0;i<sparkCount;i++){
    const s=particles[i];s.life-=step;const j=i*3;
    if(s.life>0){
      s.vy-=5.6*step;s.x+=(s.vx+.19*sin(t+i))*step;s.y+=s.vy*step;s.z+=s.vz*step;
      const floor=height(s.x,s.z);if(s.y<floor){s.y=floor;s.vy*= -.37;s.vx*=.63;s.vz*=.63;}
      sparkPositions.set([s.x,s.y,s.z],j);const b=clamp(s.life*2,0,1)*1.7;sparkColors.set([s.r*b,s.g*b,s.b*b],j);
    }else sparkPositions[j+1]=-300;
  }
  sparkGeo.attributes.position.needsUpdate=true;sparkGeo.attributes.color.needsUpdate=true;
}
function advance(){
  t+=step;const next=regionAt(p.x,p.z);if(next!==area)setArea(next);
  tempo+=(arrangements[harmony].bpm-tempo)*.034;clock+=tempo*step/60;
  const tick=Math.floor(clock*4), onTick=tick!==lastTick;
  if(onTick){
    lastTick=tick;
    const beat=tick%16, performing=finale>=0&&tick>=finaleStart;
    if(beat===0){harmony=performing?3:area;score.tempo(arrangements[harmony].bpm);}
    if(beat%4===0){meter=beat===0?1:.64;showScore(beat/4);}
    for(const event of beatAt(harmony,beat,Math.floor(tick/16),movement>2.5,performing)){
      const origin=event.kind==='wing'?world.wings[tick%world.wings.length].node.position:p;
      play(event.kind,origin.x,origin.z,event.degree,event.strength,1,event.octave);
    }
  }
  const due=pending.filter(e=>e.when<=clock);pending=pending.filter(e=>e.when>clock);
  for(const e of due)strike(e.o,e.impulse,e.depth);
  move();const lift=updateFinale(tick,onTick);energy*=.94;meter*=.866;animateWorld(lift);updateCamera(step);
}
function resize(){
  const w=window.innerWidth,h=window.innerHeight;
  renderer.setPixelRatio(Math.min(window.devicePixelRatio,1.55,Math.sqrt(2300000/(w*h))));renderer.setSize(w,h);
  camera.aspect=w/h;camera.updateProjectionMatrix();
}
function loop(ms){
  if(disposed)return;
  const delta=lastFrame===null?0:Math.min(.17,(ms-lastFrame)/1000);lastFrame=ms;accumulator+=delta;
  audioOffset=0;
  while(accumulator>=step){advance();audioOffset+=step;accumulator-=step;}
  renderer.render(scene,camera);frame=requestAnimationFrame(loop);
}
const walkKeys=['KeyW','KeyA','KeyS','KeyD','ArrowUp','ArrowLeft','ArrowDown','ArrowRight','ShiftLeft','ShiftRight'];
listen(window,'keydown',e=>{
  if(e.target.matches?.('input,button,select,textarea'))return;
  if(!walkKeys.includes(e.code)&&e.code!=='Space'&&e.code!=='KeyE')return;
  e.preventDefault();if(tour)setTour(false);
  keys.add(e.code);if(!e.repeat){if(e.code==='Space')jump=true;if(e.code==='KeyE')use=true;}
});
listen(window,'keyup',e=>keys.delete(e.code));listen(window,'blur',()=>keys.clear());
listen(canvas,'pointerdown',e=>{
  if(tour)setTour(false);activePointer=e.pointerId;pointerX=e.clientX;pointerY=e.clientY;canvas.setPointerCapture(e.pointerId);
});
listen(canvas,'pointermove',e=>{
  if(e.pointerId!==activePointer)return;
  yaw-=(e.clientX-pointerX)*.007;pitch=clamp(pitch+(e.clientY-pointerY)*.006,.07,1.1);
  pointerX=e.clientX;pointerY=e.clientY;
});
listen(canvas,'lostpointercapture',()=>{activePointer=null;});
listen(canvas,'wheel',e=>{e.preventDefault();if(tour)setTour(false);zoom=clamp(zoom*Math.exp(e.deltaY*.001),2.45,13);},{passive:false});
listen(window,'resize',resize);
listen($('sound'),'click',async()=>{
  if(busy)return;busy=true;
  try{const enabled=await score.toggle();$('sound').textContent=enabled?'Mute audio':'Enable audio';$('sound').setAttribute('aria-pressed',String(enabled));}
  catch(error){console.warn(error);$('status').textContent='Audio could not start; the garden remains playable.';}
  finally{busy=false;$('sound').blur();}
});
listen($('volume'),'input',()=>score.setVolume(Number($('volume').value)/100));
listen($('reset'),'click',()=>{reset();$('reset').blur();});
listen($('demo'),'click',()=>{if(tour)setTour(false);else{reset();setTour(true);}$('demo').blur();});
listen(canvas,'webglcontextlost',e=>{e.preventDefault();cancelAnimationFrame(frame);if(score.enabled)void score.toggle();const error=$('error');error.textContent='Graphics context lost. Reload the page to re-enter the garden.';error.hidden=false;});
listen(window,'pagehide',e=>{
  if(e.persisted)return;
  disposed=true;cancelAnimationFrame(frame);events.abort();score.dispose();player.dispose();
  const released=new Set();scene.traverse(obj=>{for(const asset of [obj.geometry,obj.material])if(asset&&!released.has(asset)){released.add(asset);asset.dispose();}});
  renderer.dispose();
});
reset();resize();advance();renderer.render(scene,camera);frame=requestAnimationFrame(loop);
