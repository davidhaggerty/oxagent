// A lightweight, original cel-painted figurine kit. The caller supplies Three.js.
const {PI, sin, cos, abs} = Math;
const kits = new WeakMap();
const finishes = {
  heroine: ['#294b55','#fff0d5','#502a47','#a44e70','#e4b474','#65beb1'],
  petal: ['#634056','#f7dcc6','#633a51','#af687b','#e4b474','#de93a1'],
  tide: ['#315463','#e0eee3','#29444f','#508384','#e4b474','#6bc3b2'],
  prism: ['#46405f','#ece4f1','#433551','#786796','#e4b474','#ac9bd0'],
};

function kit(T) {
  if (kits.has(T)) return kits.get(T);
  const sphere = new T.SphereGeometry(1,24,16);
  const gem = new T.OctahedronGeometry(1);
  const gradient = new T.DataTexture(new Uint8Array([104,165,218,255]),4,1,T.RedFormat);
  gradient.needsUpdate = true;
  const materials = new Map();
  function paint(color, flat=false) {
    const key = `${color}:${flat}`;
    if (!materials.has(key)) materials.set(key, flat
      ? new T.MeshBasicMaterial({color, toneMapped:false})
      : new T.MeshToonMaterial({color, gradientMap:gradient}));
    return materials.get(key);
  }
  function group(parent,x=0,y=0,z=0) {
    const g = new T.Group(); g.position.set(x,y,z); parent.add(g); return g;
  }
  function mesh(parent,geo,mat,x=0,y=0,z=0,sx=1,sy=sx,sz=sx,roll=0) {
    const m = new T.Mesh(geo,mat); m.position.set(x,y,z); m.scale.set(sx,sy,sz);
    m.rotation.z=roll; parent.add(m); return m;
  }
  const oval = (p,m,...args) => mesh(p,sphere,m,...args);
  const jewel = (p,m,...args) => mesh(p,gem,m,...args);
  function profile(p,m,points,depth=1,pleats=0) {
    const g = new T.LatheGeometry(points.map(([r,y])=>new T.Vector2(r,y)),48);
    const a=g.attributes.position;
    for(let i=0;i<a.count;i++) {
      const x=a.getX(i),y=a.getY(i),z=a.getZ(i), fold=1+pleats*cos(12*Math.atan2(x,z));
      a.setXYZ(i,x*fold,y,z*fold*depth);
    }
    g.computeVertexNormals(); return mesh(p,g,m);
  }
  function line(p,m,points,r) {
    const curve=new T.CatmullRomCurve3(points.map(a=>new T.Vector3(...a)));
    return mesh(p,new T.TubeGeometry(curve,16,r,7,false),m);
  }
  // Paint marks follow the ellipsoid surface instead of protruding from it.
  function decal(parent,material,shape,surface) {
    const geometry=new T.ShapeGeometry(shape,16), a=geometry.attributes.position;
    for(let i=0;i<a.count;i++) a.setZ(i,surface(a.getX(i),a.getY(i)));
    return mesh(parent,geometry,material);
  }
  function mark(parent,m,surface,x,y,w,h,angle=0) {
    const s=new T.Shape(); s.absellipse(x,y,w,h,0,2*PI,false,angle);
    return decal(parent,m,s,surface);
  }
  const result={paint,group,mesh,oval,jewel,profile,line,decal,mark};
  kits.set(T,result); return result;
}

/** Create a ~2.2-unit, +Z-facing actor. Set root position/yaw; call pose per frame. */
export function createFigurine(T,parent,{finish='heroine'}={}) {
  const {paint,group,mesh,oval,jewel,profile,line,decal,mark}=kit(T);
  const [cloth,ivory,hair,middle,gold,accent]=(finishes[finish]??finishes.heroine).map(c=>paint(c));
  const skin=paint('#efbcaa'), ink=paint('#382137',true), flush=paint('#d98287',true);
  const root=group(parent), body=group(root,0,1.03), skirt=group(body), head=group(body,0,.71);
  oval(body,cloth,0,.29,0,.245,.28,.155);
  oval(body,skin,0,.53,0,.088,.12,.082);
  oval(body,ivory,0,.39,.127,.127,.123,.046);
  jewel(body,accent,0,.418,.179,.043,.056,.024);
  oval(body,gold,0,.095,0,.263,.063,.196);
  profile(skirt,ivory,[[0,-.36],[.36,-.36],[.46,-.32],[.44,-.23],[.32,-.1]],.85,.065);
  profile(skirt,cloth,[[0,-.295],[.465,-.307],[.454,-.22],[.38,-.095],[.31,.018],[.25,.117]],.85,.048);
  for(const side of [-1,1]) {
    line(body,ivory,[[side*.105,.4,.164],[side*.168,.465,.115],[side*.186,.469,-.043],[side*.145,.31,-.127],[side*.099,.117,-.178]],.024);
    line(skirt,gold,[[side*.212,.02,.155],[side*.277,-.106,.197],[side*.366,-.263,.218]],.012);
  }
  // A gridded overlay follows the skirt's flare rather than cutting across it.
  const apronDepth=(x,y)=>{
    const r=.252+(.117-y)*.54;
    return .85*Math.sqrt(Math.max(0,r*r-x*x))+.035;
  };
  const apron=new T.PlaneGeometry(1,1,16,14), points=apron.attributes.position;
  for(let i=0;i<points.count;i++) {
    const u=2*points.getX(i), v=.5-points.getY(i),
      x=u*(.134+.084*v*v), y=.108-v*(.409-.045*u*u)-.018*(1-u*u)*(1-v);
    points.setXYZ(i,x,y,apronDepth(x,y));
  }
  apron.computeVertexNormals(); mesh(skirt,apron,ivory);
  for(let i=-2;i<=2;i++) {
    const x=i*.058,y=-.225+abs(i)*.008;
    jewel(skirt,i===0?accent:gold,x,y,apronDepth(x,y)+.006,i===0?.024:.012,.019,.008);
  }
  const bow=group(body,0,.085,-.195), tails=[];
  for(const s of [-1,1]) {
    oval(bow,accent,s*.091,.023,0,.13,.058,.038,s*.28);
    const tail=group(bow,s*.047,-.022,-.01);
    oval(tail,accent,s*.039,-.123,0,.044,.142,.02,s*.33); tails.push(tail);
  }
  jewel(bow,gold,0,.016,-.024,.048,.049,.027);

  oval(head,hair,0,.054,-.069,.321,.32,.235);
  oval(head,skin,0,-.02,.037,.252,.258,.214);
  const surface=(x,y)=>.04+.214*Math.sqrt(Math.max(0,1-(x/.252)**2-((y+.02)/.258)**2));
  for(const s of [-1,1]) {
    const eye=new T.Shape();
    eye.moveTo(s*.046,-.004); eye.quadraticCurveTo(s*.091,.061,s*.151,.029);
    eye.quadraticCurveTo(s*.143,-.015,s*.1,-.027); eye.quadraticCurveTo(s*.067,-.027,s*.046,-.004);
    // ShapeGeometry normalizes winding; the eyes have no white globes or protruding pupils.
    decal(head,ink,eye,surface);
    mark(head,paint('#ffe8cb',true),(x,y)=>surface(x,y)+.003,s*.092,.021,.012,.009);
    mark(head,flush,surface,s*.149,-.063,.033,.011,s*.16);
    oval(head,hair,s*.248,.021,-.015,.075,.222,.15,s*.16);
    jewel(head,gold,s*.229,-.153,.11,.026,.047,.021);
  }
  const smile=new T.Shape(); smile.moveTo(-.029,-.127);
  smile.quadraticCurveTo(0,-.151,.029,-.125); smile.quadraticCurveTo(0,-.169,-.029,-.127);
  decal(head,ink,smile,surface);
  oval(head,middle,-.108,.166,.155,.16,.086,.113,.53);
  oval(head,hair,.099,.165,.157,.176,.091,.105,-.48);
  oval(head,middle,.174,.133,.108,.106,.073,.1,-.61);
  // An ivory scalloped crown and a brass leaf repeat the garden's arch and trail rhythm.
  for(let i=-3;i<=3;i++) {
    oval(head,ivory,i*.064,.337-i*i*.004,-.014,.042,.042,.095,-i*.105);
  }
  jewel(head,gold,.232,.21,.152,.031,.063,.019,-.43);
  jewel(head,accent,.23,.208,.166,.016,.026,.015,-.43);
  const hairPivot=group(head,0,.013,-.185);
  oval(hairPivot,hair,0,-.13,-.041,.224,.274,.109);
  oval(hairPivot,middle,-.109,-.197,-.14,.044,.175,.022,-.18);
  oval(hairPivot,middle,.098,-.222,-.136,.046,.142,.024,.19);
  const limbs=[];
  for(const s of [-1,1]) {
    const hip=group(root,s*.124,.734), knee=group(hip,0,-.322);
    oval(hip,ivory,0,-.121,0,.082,.207,.077);
    oval(knee,ivory,0,-.127,0,.059,.174,.059);
    oval(knee,cloth,0,-.32,.048,.084,.086,.131);
    oval(knee,gold,0,-.275,.108,.042,.017,.051);
    const arm=group(body,s*.242,.384), wrist=group(arm,0,-.23);
    oval(arm,cloth,0,-.03,0,.115,.117,.105);
    oval(arm,ivory,0,-.113,0,.082,.048,.08);
    oval(arm,skin,0,-.184,0,.054,.092,.051);
    oval(wrist,skin,0,-.073,.006,.049,.101,.047);
    oval(wrist,ivory,0,-.102,.007,.054,.024,.051);
    limbs.push({s,hip,knee,arm,wrist});
  }
  let sway=0, velocity=0;
  function reset(){sway=velocity=0;}
  function pose(t,dt,stride,speed,airborne,lift,acceleration) {
    speed=Math.max(0,Math.min(speed,1));
    dt=Math.max(0,Math.min(dt,.05));
    const push=Math.max(-.25,Math.min(.25,acceleration*.017));
    velocity+=((push+sin(t*2)*.04-sway)*32-velocity*7)*dt;
    sway+=velocity*dt;
    body.position.y=1.03+.012*sin(t*2.5)+.041*abs(sin(stride))*speed;
    body.rotation.x=.14*speed; skirt.rotation.z=.077*sin(stride)*speed;
    head.rotation.y=.17*sin(t*.9)*(1-speed);
    head.rotation.z=-skirt.rotation.z*.5+.035*sin(t*1.2);
    hairPivot.rotation.x=-sway-.19*speed+.02*lift;
    hairPivot.rotation.z=.042*sin(t*3)+skirt.rotation.z;
    for(const [i,{s,hip,knee,arm,wrist}] of limbs.entries()) {
      const wave=sin(stride+i*PI);
      hip.rotation.x=airborne?-.44-s*.25:-wave*.65*speed;
      knee.rotation.x=airborne?.74+s*.17:Math.max(0,wave)*.77*speed;
      arm.rotation.x=airborne?-.46:.58*wave*speed;
      arm.rotation.z=s*(airborne?.48:.16);
      wrist.rotation.x=-.23-.23*speed;
      tails[i].rotation.x=-1.45*sway-.31*speed+.066*sin(t*4+i);
      tails[i].rotation.z=s*.09*sin(t*3+i);
    }
  }
  // Static regional guardians share the casting, but have their own gestures.
  function display(gesture) {
    pose(0,0,0,0,false,0,0);
    head.rotation.y=gesture==='tide'?.27:-.18;
    head.rotation.z=gesture==='petal'?-.13:.09;
    for(const {s,arm,wrist} of limbs) {
      const raised=gesture==='prism'||(gesture==='petal'?s>0:s<0);
      arm.rotation.z=s*(raised?.62:.22); arm.rotation.x=raised?-.68:.10;
      wrist.rotation.x=raised?-.72:-.24;
    }
  }
  pose(0,0,0,0,false,0,0);
  return {root,pose,reset,display};
}
