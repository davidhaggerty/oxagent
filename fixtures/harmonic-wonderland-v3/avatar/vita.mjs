import {Box3, Group, Vector3} from '../vendor/three.module.js';
import {GLTFLoader} from '../vendor/GLTFLoader.js';
import {VRMLoaderPlugin, VRMUtils} from '../vendor/three-vrm.module.min.js';

// Load as modules so ticketed previews work inside the opaque-origin Canvas frame.
async function modelBytes(signal) {
  signal?.throwIfAborted();
  const modules=await Promise.all([import('./vita-1.mjs'),import('./vita-2.mjs'),import('./vita-3.mjs')]);
  signal?.throwIfAborted();
  const chunks=modules.map(module=>atob(module.default));
  const bytes=new Uint8Array(chunks.reduce((n,s)=>n+s.length,0));
  let offset=0;
  for(const s of chunks) {
    for(let i=0;i<s.length;i++) bytes[offset+i]=s.charCodeAt(i);
    offset+=s.length;
  }
  return bytes.buffer;
}

/** A rigged +Z-facing actor, with its origin at the feet and ~2.15 units tall. */
export async function loadVita(parent,{height=2.15,signal}={}) {
  const loader=new GLTFLoader();
  loader.register(parser=>new VRMLoaderPlugin(parser));
  const gltf=await loader.parseAsync(await modelBytes(signal),'');
  const vrm=gltf.userData.vrm;
  if(!vrm) throw new Error('Vita asset has no VRM rig');
  if(signal?.aborted) {VRMUtils.deepDispose(vrm.scene); signal.throwIfAborted();}
  VRMUtils.rotateVRM0(vrm);
  const root=new Group(), stage=new Group();
  root.name='Vita'; root.add(stage); stage.add(vrm.scene);
  const bounds=new Box3().setFromObject(vrm.scene,true);
  const size=bounds.getSize(new Vector3()), scale=height/size.y;
  stage.scale.setScalar(scale);
  vrm.scene.position.y-=bounds.min.y;
  vrm.scene.traverse(node=>{if(node.isSkinnedMesh) node.frustumCulled=false;});
  const bone=name=>vrm.humanoid.getNormalizedBoneNode(name);
  const hips=bone('hips'), chest=bone('chest'), head=bone('head');
  const legs=['left','right'].map(side=>[bone(`${side}UpperLeg`),bone(`${side}LowerLeg`),bone(`${side}Foot`)]);
  const arms=['left','right'].map(side=>[bone(`${side}UpperArm`),bone(`${side}LowerArm`)]);
  const rest=hips.position.y;
  let previousEnergy=0;
  function pose(t,dt,stride,speed=0,airborne=false,lift=0,acceleration=0) {
    dt=Math.min(.05,Math.max(0,dt)); speed=Math.min(1,Math.max(0,speed));
    const wave=Math.sin(stride), lean=Math.min(.14,Math.max(-.14,acceleration*.009));
    hips.position.y=rest+.006*Math.sin(t*3)+.022*Math.abs(wave)*speed;
    hips.rotation.set(0,.09*wave*speed,.032*wave*speed);
    chest.rotation.set(.17*speed+lean,-.13*wave*speed,-.042*wave*speed);
    head.rotation.set(airborne?Math.max(-.14,Math.min(.14,-lift*.026)):0,.16*Math.sin(t*.9)*(1-speed),.048*Math.sin(t*1.3));
    for(let i=0;i<2;i++) {
      const sign=i===0?1:-1, phase=wave*sign, [thigh,knee,foot]=legs[i], [arm,elbow]=arms[i];
      thigh.rotation.x=airborne?-.43+sign*.19:phase*.55*speed;
      knee.rotation.x=airborne?.61+sign*.19:Math.max(0,-phase)*.83*speed;
      foot.rotation.x=airborne?-.16:Math.max(0,phase)*.24*speed;
      arm.rotation.set(-.12,-.23*sign*phase*speed,sign*(airborne?.85:1.32));
      elbow.rotation.set(0,-sign*(.31+speed*.48),sign*.10);
    }
    const blink=Math.max(0,1-Math.abs((t+.8)%4.1-3.95)/.105);
    previousEnergy+=(speed-previousEnergy)*Math.min(1,dt*8);
    vrm.expressionManager?.setValue('blink',blink);
    vrm.expressionManager?.setValue('happy',.12+previousEnergy*.21);
    vrm.expressionManager?.setValue('aa',airborne?.12:0);
    vrm.update(dt);
  }
  function reset() {
    previousEnergy=0;
    pose(0,0,0);
    vrm.springBoneManager?.reset();
  }
  reset(); parent.add(root);
  return {root,vrm,pose,reset,dispose(){root.removeFromParent(); VRMUtils.deepDispose(vrm.scene);}};
}
