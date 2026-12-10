import * as T from '../../fixtures/harmonic-wonderland-v3/vendor/three.module.js';
import {createFigurine} from '../../fixtures/harmonic-wonderland-v2/figurine.mjs';
import {sin,cos,PI,TAU,hypot,abs,clamp,group,mesh,tube,lathe,ellipse,mat,seeded} from './geometry.mjs';

export const regions = [
  {name:'Petal Overture', hint:'Brush the lantern flowers to collect the Petal motif.', color:'#ff96cd'},
  {name:'The Tideglass Pools', hint:'Wade into the blue pools or jump onto a velvet cap.', color:'#54ffdc'},
  {name:'Prism Conservatory', hint:'Strike a crystal to send a note down the colonnade.', color:'#bdb3ff'},
  {name:'The Crown of Overtones', hint:'Collect all three motifs, then touch or resonate with the Crown.', color:'#ffcd83'}
];
const trail = [[0,12],[0,5],[-.5,-2],[-7,-9],[-13,-15],[-13,-21],[-6,-24],[4,-24],[12,-27],[12,-33],[5,-38],[0,-43],[0,-50]];
const pools=[[-13,-15,8.4],[-15,-25,4.3]];
const finishes = [
  {shade:'#334b50', lit:'#685669', enamel:'#9a6177', jewel:'#f1abac'},
  {shade:'#244653', lit:'#42676c', enamel:'#497c7e', jewel:'#81cfc1'},
  {shade:'#333653', lit:'#5c5577', enamel:'#766691', jewel:'#b5a7df'},
  {shade:'#3b354b', lit:'#785f65', enamel:'#926d78', jewel:'#f3c388'},
];
const brass='#e7ba87', stone='#4d405a';
const c = new T.Color();
export const crownPosition=[0,-44];
export function regionAt(x,z){return z < -38 ? 3 : z < -21 && x > -2 ? 2 : z < -7 && x < -3 ? 1 : 0;}
function lineDist(x,z,a,b){
  const u=b[0]-a[0],v=b[1]-a[1],t=clamp(((x-a[0])*u+(z-a[1])*v)/(u*u+v*v),0,1);
  return hypot(x-a[0]-t*u,z-a[1]-t*v);
}
function trailDist(x,z){let d=100; for(let i=1;i<trail.length;i++) d=Math.min(d,lineDist(x,z,trail[i-1],trail[i]));return d;}
export function height(x,z){
  const base=.21*sin(x*.26)+.19*cos(z*.25)+.15*sin(x*.45+z*.27)+.07*sin(x*1.05-z*.67);
  let depth=0;
  for(const [px,pz,r] of pools) depth=Math.max(depth,.94*Math.max(0,1-(hypot(x-px,z-pz)/r)**4));
  const rim=Math.max(0,abs(x)-23, z-14,-z-51);
  return base-depth+Math.min(4,rim*rim*.062);
}
export function wetAt(x,z,h=height(x,z)){return h<-.42 && pools.some(([a,b,r])=>hypot(x-a,z-b)<r);}

function sky(scene) {
  const geo=new T.SphereGeometry(165,48,24);
  const material=new T.ShaderMaterial({side:T.BackSide,depthWrite:false,uniforms:{time:{value:0},lift:{value:0},pulse:{value:0},tint:{value:new T.Color('#ff77bd')}},
    vertexShader:'varying vec3 sky; void main(){sky=position;gl_Position=projectionMatrix*modelViewMatrix*vec4(position,1.);}',
    fragmentShader:`varying vec3 sky; uniform float time,lift,pulse; uniform vec3 tint;
    float hash(vec2 p){return fract(sin(dot(p,vec2(27.1,83.7)))*43758.5);}
    float n(vec2 p){vec2 i=floor(p),f=fract(p);f=f*f*(3.-2.*f);return mix(mix(hash(i),hash(i+vec2(1,0)),f.x),mix(hash(i+vec2(0,1)),hash(i+1.),f.x),f.y);}
    void main(){vec3 d=normalize(sky); float h=d.y;
      vec3 color=mix(vec3(.45,.32,.43),vec3(.058,.066,.17),smoothstep(-.03,.72,h));
      vec3 sun=normalize(vec3(-.46,.22,-.88)); float a=distance(d,sun);
      color+=vec3(1.,.44,.20)*exp(-a*a*8.)*.56;
      color+=vec3(1.,.49,.24)*exp(-a*a*62.)*.76;
      color+=vec3(1.2,.75,.42)*(1.-smoothstep(.058,.060,a));
      vec2 p=vec2(atan(d.x,-d.z)*3.,h*10.); float m=n(p*2.+vec2(time*.023,0.))*.65+n(p*4.5)*.25+n(p*10.)*.1;
      float cloud=smoothstep(.52,.78,m)*smoothstep(.0,.14,h)*(1.-smoothstep(.26,.62,h));
      color=mix(color,vec3(.65,.42,.48)+vec3(.23,.27,.32)*m,cloud*.82);
      float band=sin(p.x*2.8+sin(p.x*1.7+time*.3)*.6)*.08+.55;
      color+=vec3(.17,.8,.65)*exp(-abs(h-band)*22.)*(.12+lift*.86)*(.4+.6*m);
      vec2 s=p*vec2(62.,125.);float star=step(.981,hash(floor(s)))*(1.-smoothstep(.04,.20,length(fract(s)-.5)));
      color+=vec3(.7,.71,1.)*star*smoothstep(.15,.4,h);
      vec3 planet=normalize(vec3(.47,.30,-.85));
      vec2 orb=vec2(dot(d-planet,normalize(cross(vec3(0.,1.,0.),planet))),d.y-planet.y);
      float radius=.097, r=length(orb), halo=exp(-abs(r-radius)*46.);
      color+=vec3(.46,.26,.58)*halo*.72;
      vec2 q=mat2(.906,-.423,.423,.906)*orb;
      float rr=length(q*vec2(1.,3.8));
      float rings=smoothstep(.126,.137,rr)*(1.-smoothstep(.22,.238,rr));
      float ringColor=.6+.4*sin(rr*395.);
      color=mix(color,vec3(.89,.58,.73),rings*ringColor*.52);
      if(r<radius){
        float texture=n(orb*85.+vec2(0.,q.x*42.))*.24+n(orb*180.)*.14;
        float light=smoothstep(-.065,.085,-q.x+q.y*.36);
        vec3 disc=mix(vec3(.17,.067,.30),vec3(.89,.45,.57),light*.91+texture*.27);
        color=mix(disc,color,smoothstep(radius-.002,radius,r));
        if(q.y<0.)color=mix(color,vec3(1.,.73,.75),rings*ringColor*.63);
      }
      for(int i=0;i<4;i++){
        float k=float(i), rail=band+k*.019+sin(p.x*1.9+k+time*.32)*.027;
        float veil=exp(-abs(h-rail)*(42.+k*7.));
        color+=mix(vec3(.23,.91,.74),vec3(.71,.32,.77),k*.29)*veil*(.055+pulse*.04+lift*.21)*smoothstep(.28,.76,m);
      }
      color+=tint*exp(-abs(h-.13)*8.)*pulse*.065;
      gl_FragColor=vec4(color,1.);
    }`});
  mesh(scene,geo,material,0,0,-20).renderOrder=-10;
  return material.uniforms;
}
function scoreTrail(scene){
  const floor=new T.RingGeometry(.82,1,18);floor.rotateX(-PI/2);
  const uniforms={time:{value:0},beat:{value:0},pulse:{value:0},tint:{value:new T.Color('#ffc6a5')}};
  const material=new T.ShaderMaterial({transparent:true,depthWrite:false,side:T.DoubleSide,blending:T.AdditiveBlending,uniforms,
    vertexShader:`attribute float phrasing;varying float phase;void main(){phase=phrasing;gl_Position=projectionMatrix*modelViewMatrix*instanceMatrix*vec4(position,1.);}`,
    fragmentShader:`varying float phase;uniform float time,beat,pulse;uniform vec3 tint;
    void main(){float gate=pow(.5+.5*cos(6.28318*(phase*.18-beat*.5)),6.);
      float mist=.45+.5*sin(time*.4+phase*.12);
      gl_FragColor=vec4(mix(tint,vec3(1.,.87,.58),gate),.15+mist*.12+gate*(.31+pulse*.16));}`});
  const count=330, markers=new T.InstancedMesh(floor,material,count), phase=new Float32Array(count), obj=new T.Object3D();
  let n=0;
  for(let i=1;i<trail.length;i++){
    const [ax,az]=trail[i-1],[bx,bz]=trail[i], dx=bx-ax,dz=bz-az,len=hypot(dx,dz), steps=Math.floor(len/.53);
    for(let j=0;j<steps&&n+1<count;j++)for(const side of [-1,1]){
      const width=1.38+.09*sin(j*.67), u=j/steps;
      const x=ax+dx*u+side*dz/len*width,z=az+dz*u-side*dx/len*width;
      obj.position.set(x,height(x,z)+.036,z);obj.scale.setScalar(j%4===0?.171:.081);obj.updateMatrix();markers.setMatrixAt(n,obj.matrix);phase[n]=n*.5;n++;
    }
  }
  floor.setAttribute('phrasing',new T.InstancedBufferAttribute(phase,1));markers.count=n;scene.add(markers);return uniforms;
}
function field(scene, random) {
  const grid=new T.PlaneGeometry(76,94,126,146);grid.rotateX(-PI/2);grid.translate(0,0,-20);
  const pos=grid.attributes.position, colors=[], palettes=finishes.map(p=>[new T.Color(p.shade),new T.Color(p.lit)]);
  const path=new T.Color('#bd9891'), vein=new T.Color('#ffd5b4');
  for(let i=0;i<pos.count;i++){
    const x=pos.getX(i),z=pos.getZ(i),h=height(x,z),d=trailDist(x,z),[lo,hi]=palettes[regionAt(x,z)];
    pos.setY(i,h);
    c.copy(lo).lerp(hi,.32+.27*sin(x*.78+z*.37)*cos(z*.46)+random()*.32);
    const road=1-T.MathUtils.smoothstep(d,1.25,2.25);
    c.lerp(path,road*(.68+.17*sin(1.63*x+z*1.81)*sin(z*2.29)+random()*.12));
    c.lerp(vein,Math.max(0,1-abs(d-1.28)*5)*.43);
    colors.push(c.r,c.g,c.b);
  }
  grid.setAttribute('color',new T.Float32BufferAttribute(colors,3));grid.computeVertexNormals();
  const material=new T.MeshStandardMaterial({vertexColors:true,roughness:.93});
  material.onBeforeCompile=shader=>{
    shader.vertexShader='varying vec2 land;\n'+shader.vertexShader.replace('#include <begin_vertex>','#include <begin_vertex>\nland=position.xz;');
    shader.fragmentShader=`varying vec2 land;
      float speck(vec2 p){return fract(sin(dot(p,vec2(173.1,53.9)))*43758.5453);}
      \n`+shader.fragmentShader.replace('#include <color_fragment>',`#include <color_fragment>
      vec2 p=vec2(land.x+land.y*.24,land.y-land.x*.42)*3.2;
      p+=.14*vec2(sin(p.y*1.8),sin(p.x*1.2));p.x+=floor(p.y)*.5;
      vec2 cell=abs(fract(p)-.5);float edge=max(cell.x,cell.y);
      float seam=smoothstep(.43,.49,edge)*.21;
      float road=smoothstep(.90,1.32,diffuseColor.r/max(.01,diffuseColor.b));
      float grit=speck(floor(land*45.)), stone=speck(floor(p));
      diffuseColor.rgb *= 1.0 + road*(stone*.15-seam) + (grit-.5)*.16;
      `);
  };
  mesh(scene,grid,material);
}
function grass(scene,random){
  const blade=new T.BufferGeometry();blade.setAttribute('position',new T.Float32BufferAttribute([-.08,0,0,.09,0,0,-.065,.32,.02,.064,.33,.026,-.02,.62,.13,.034,.6,.11,.06,.85,.24],3));blade.setIndex([0,1,2,1,3,2,2,3,4,3,5,4,4,5,6]);blade.computeVertexNormals();
  const material=new T.MeshStandardMaterial({color:0xffffff,side:T.DoubleSide,roughness:.83});
  const wind={value:0}, actor={value:new T.Vector2()}, beat={value:0};
  material.onBeforeCompile=s=>{
    s.uniforms.wind=wind;s.uniforms.actor=actor;s.uniforms.beat=beat;
    s.vertexShader='uniform float wind,beat; uniform vec2 actor;\n'+s.vertexShader.replace('#include <begin_vertex>',`#include <begin_vertex>
    vec2 origin=instanceMatrix[3].xz; vec2 away=origin-actor;
    float push=1.-smoothstep(.15,2.7,length(away));
    transformed.z+=position.y*position.y*(sin(wind*1.8+origin.x*.41+origin.y*.38)*.26 + push*.9+beat*.22);`);
  };
  const blades=new T.InstancedMesh(blade,material,8700), dummy=new T.Object3D();
  const accents=finishes.map(p=>[p.lit,p.enamel,p.jewel].map(x=>new T.Color(x)));
  let i=0;
  for(let patch=0;patch<1500&&i<8700;patch++){
    const cx=(random()-.5)*61,cz=15-random()*70;
    if(trailDist(cx,cz)<2||wetAt(cx,cz))continue;
    const color=accents[regionAt(cx,cz)][Math.floor(random()*3)], size=.25+.62*random()**2;
    for(let j=0;j<8&&i<8700;j++){
      const x=cx+(random()-.5)*1.7,z=cz+(random()-.5)*1.7;
      if(wetAt(x,z)||trailDist(x,z)<1.75)continue;
      dummy.position.set(x,height(x,z)-.012,z);dummy.rotation.set(.22*(random()-.5),random()*TAU,.34*(random()-.5));dummy.scale.set(.7+random()*.8,size*(.5+random()),1);
      dummy.updateMatrix();blades.setMatrixAt(i,dummy.matrix);blades.setColorAt(i++,color);
    }
  }
  blades.count=i;scene.add(blades);return {wind,actor,beat};
}
function flowerDrifts(scene){
  const random=seeded(82391), colors=['#ff8bbb','#ffc479','#ac86f7','#5edec9','#fbe6b4'].map(h=>new T.Color(h));
  const petal=new T.CircleGeometry(1,7), material=new T.MeshStandardMaterial({color:0xffffff,side:T.DoubleSide,roughness:.55,emissive:'#b165a3',emissiveIntensity:.16});
  const bed=new T.InstancedMesh(petal,material,6600), transform=new T.Object3D();let n=0;
  for(let i=0;i<430&&n+15<bed.instanceMatrix.count;i++){
    const x=(random()-.5)*54,z=12-random()*62;
    if(wetAt(x,z)||trailDist(x,z)<1.72)continue;
    const hue=colors[Math.floor(random()*colors.length)], groupSize=2+Math.floor(random()*4);
    for(let f=0;f<groupSize&&n+5<=bed.instanceMatrix.count;f++){
      const a=random()*TAU,d=random()*.94,bx=x+cos(a)*d,bz=z+sin(a)*d;
      if(wetAt(bx,bz)||trailDist(bx,bz)<1.55)continue;
      const size=.038+random()*.067,y=height(bx,bz)+.066+random()*.13;
      for(let j=0;j<5;j++){
        const angle=j*TAU/5+a;
        transform.position.set(bx+cos(angle)*size*.61,y,bz+sin(angle)*size*.61);
        transform.rotation.set(-PI/2,.13*sin(angle),angle);
        transform.scale.set(size,size*.55,1);transform.updateMatrix();bed.setMatrixAt(n,transform.matrix);bed.setColorAt(n++,hue);
      }
    }
  }
  bed.count=n;scene.add(bed);
}
function surface(scene){
  const water=new T.ShaderMaterial({side:T.DoubleSide,transparent:true,depthWrite:false,uniforms:{time:{value:0},waves:{value:Array.from({length:8},()=>new T.Vector4(0,0,-99,0))}},
    vertexShader:`varying vec2 world; varying vec3 vPos; void main(){vec4 p=modelMatrix*vec4(position,1.);world=p.xz;vPos=p.xyz;gl_Position=projectionMatrix*viewMatrix*p;}`,
    fragmentShader:`varying vec2 world; varying vec3 vPos; uniform float time; uniform vec4 waves[8];
    void main(){float d=min(length(world-vec2(-13.,-15.))/8.4,length(world-vec2(-15.,-25.))/4.3); if(d>1.)discard;
    float h=sin(world.x*2.7+world.y*4.1+time*2.7)*sin(world.y*3.6-world.x*1.5+time*1.7)*.52;
    float rip=0.; for(int i=0;i<8;i++){float age=time-waves[i].z;float r=distance(world,waves[i].xy)-age*3.; rip+=sin(r*17.)*exp(-3.*abs(r))*max(0.,1.-age*.58)*waves[i].w;}
    vec3 view=normalize(cameraPosition-vPos);
    float glint=pow(max(0.,cos(h*2.+view.x*2.+world.x*.45+time*.91)),13.);
    vec3 col=mix(vec3(.046,.43,.53),vec3(.32,.91,.79),.48+h*.47)+vec3(.43,.58,.60)*glint*.6;
    col+=max(0.,rip)*vec3(.42,.8,.74)+smoothstep(.84,1.,d)*vec3(.22,.26,.18);
    float horizon=1.-smoothstep(10.,53.,length(cameraPosition-vPos));
    gl_FragColor=vec4(mix(vec3(.48,.29,.51),col,.35+.65*horizon),.72+max(0.,rip)*.15);}`});
  const plane=new T.PlaneGeometry(28,30);plane.rotateX(-PI/2);mesh(scene,plane,water,-13,-.42,-20);
  return water.uniforms;
}
function flower(parent,color,degree,size){
  const stalk=group(parent), stem=mat('#30988a',.11), petal=mat(color,.18), tip=mat('#ffedb5',.52);
  tube(stalk,[[0,0,0],[.06,.3,0],[-.033,.61,.03],[.06,.98,0]],.029,stem,12);
  for(const s of [-1,1]){
    const leaf=ellipse(stalk,stem,s*.176,.38+(s+1)*.09,.012,.226,.069,.037,s*.54);
    leaf.rotation.y=s*.5;
  }
  const bloom=group(stalk,.064,.98);bloom.rotation.x=.25*sin(degree+1);
  for(let j=0;j<11;j++){
    const a=j*TAU/11,b=group(bloom);b.rotation.y=a;
    ellipse(b,petal,0,.055,.233,.132,.065,.251).rotation.x=-.27;
    ellipse(b,mat('#ffc3dc',.25),0,.083,.168,.036,.026,.13).rotation.x=-.19;
    ellipse(b,tip,0,.117,.383,.033,.025,.074);
  }
  for(let j=0;j<7;j++)ellipse(bloom,tip,sin(j*TAU/7)*.099,.096,cos(j*TAU/7)*.099,.037,.045,.037);
  ellipse(bloom,mat('#ffe3a4',.96),0,.11,0,.078,.068,.078);
  stalk.scale.setScalar(size);return stalk;
}
function mushroom(parent,size,palette){
  const capMat=mat(palette,.17), ivory=mat('#ffe0b8',.14), gill=mat('#ec96bb',.23);
  const stalk=group(parent);stalk.scale.setScalar(size);
  tube(stalk,[[0,0,0],[.09,.26,0],[.04,.55,0],[0,.8,0]],.146,ivory,10);
  const cap=group(stalk,0,.82);
  lathe(cap,[[0,-.075],[.32,-.08],[.57,-.07],[.73,-.018],[.76,.047],[.71,.14],[.57,.24],[.38,.34],[.20,.394],[0,.414]],capMat);
  lathe(cap,[[.02,-.088],[.34,-.091],[.57,-.079],[.739,-.02]],gill);
  const piping=mat('#ffbeac',.73);
  for(let j=0;j<3;j++){
    const points=Array.from({length:21},(_,i)=>{
      const a=i*TAU/20,r=.735-.011*j;return [sin(a)*r,.026+j*.029+.012*sin(a*8+j),cos(a)*r];
    });
    tube(cap,points,.009,piping,42);
  }
  for(let i=0;i<13;i++){
    const a=i*TAU/13,r=.23+.45*((i*7%13)/13);
    ellipse(cap,ivory,sin(a)*r,.391-.65*r*r,cos(a)*r,.046+.026*(i%3),.023,.055);
    tube(cap,[[sin(a)*.18,-.096,cos(a)*.18],[sin(a)*.42,-.094,cos(a)*.42],[sin(a)*.69,-.04,cos(a)*.69]],.012,ivory,5);
  }
  return cap;
}
function crystalGeometry(){
  const sides=6, pos=[], color=[], cols=['#bd8eff','#673dd6','#7ff8fc','#3f67ba','#df8bd7','#a9dfff'].map(x=>new T.Color(x));
  function point(i,r,y){return [sin(i*TAU/sides)*r,y,cos(i*TAU/sides)*r];}
  function tri(a,b,d,col){pos.push(...a,...b,...d);for(let k=0;k<3;k++)color.push(col.r,col.g,col.b);}
  for(let i=0;i<sides;i++){
    const a=point(i,.65,0), b=point(i+1,.65,0), d=point(i,1,2.45), e=point(i+1,1,2.45), col=cols[i];
    tri(a,b,d,col);tri(b,e,d,col);tri(d,e,[.29,3.38,-.13],col.clone().lerp(new T.Color('#ffffff'),.29));
  }
  const geo=new T.BufferGeometry();geo.setAttribute('position',new T.Float32BufferAttribute(pos,3));geo.setAttribute('color',new T.Float32BufferAttribute(color,3));geo.computeVertexNormals();return geo;
}
const prism=crystalGeometry(), prismMat=new T.MeshStandardMaterial({vertexColors:true,side:T.DoubleSide,metalness:.23,roughness:.26,emissive:'#9b6eff',emissiveIntensity:.28});
function crystal(parent,size,phase){
  const core=group(parent);mesh(core,prism,prismMat,0,0,0,.33*size,.68*size,.33*size);
  for(let i=0;i<5;i++){
    const a=i*TAU/5+phase;
    const p=mesh(parent,prism,prismMat,sin(a)*.39*size,0,cos(a)*.39*size,.164*size,.23*size,.16*size);p.rotation.set(cos(a)*.4,a,sin(a)*.46);
  }
  const ring=mesh(parent,'ring',mat('#acffec',.58,.28),0,.09,0,.67*size);ring.rotation.x=-PI/2;
  return core;
}
function arch(parent,x,z,r,angle,colors){
  const g=group(parent,x,height(x,z)-.25,z);g.rotation.y=angle;
  const stone=mat(colors[0],.12,.14), rim=mat(colors[1],.59,.33), points=[];
  for(let i=0;i<=18;i++){
    const a=i*PI/18;points.push([r*cos(a),1.3+r*sin(a),0]);
    const rib=mesh(g,'facet',stone,r*cos(a),1.3+r*sin(a),0,.34,.52,.36);rib.rotation.z=a;
    if(i%3===0){mesh(g,'facet',rim,(r+.31)*cos(a),1.3+(r+.31)*sin(a),0,.17,.26,.20).rotation.z=a;}
  }
  tube(g,points,.17,stone,32);
  for(const s of [-1,1]){
    mesh(g,'rod',stone,r*s,.62,0,.48,1.46,.48);
    for(const y of [.1,.39,1.2]) mesh(g,'rod',rim,r*s,y,0,.49,.055,.49);
    for(const dz of [-.24,.24])tube(g,points.map(([a,b])=>[a,b,dz]),.036,rim,34);
  }
  return g;
}
function landmarks(scene, random){
  const bark=mat('#5c324e',.13), lip=mat('#ffb995',.45), hills=mat('#453054',.13);
  for(const [x,z,s] of [[-9,-1,4.1],[7,-2,3.7],[-21,-13,4.5],[-22,-20,3.8],[19,-18,4.4],[22,-37,5.4],[-17,-43,3.1],[20,3,3.9]]){
    const base=group(scene,x,height(x,z),z); mushroom(base,s,finishes[regionAt(x,z)].enamel);
    for(let i=0;i<4;i++){const a=random()*TAU;const root=group(scene,x+sin(a)*(2+random()*1.3),height(x+sin(a)*3,z+cos(a)*3),z+cos(a)*(2+random()*1.3));mushroom(root,.49+random()*.89,finishes[regionAt(x,z)].enamel);}
  }
  for(const [x,z,s] of [[-16,1,1.4],[9,5,1.1],[-25,-32,1.9],[22,-8,1.6],[24,-26,1.3],[-11,-36,1.5],[12,-46,1.55]]){
    const g=group(scene,x,height(x,z),z);g.scale.setScalar(s);
    tube(g,[[0,0,0],[.32,1.1,.1],[.13,2.8,-.14],[-.42,4.3,.1]],.34,bark,17);
    for(let i=0;i<6;i++){
      const a=i*TAU/6,dx=cos(a),dz=sin(a),y=3.25+.54*sin(i*2.5);
      tube(g,[[.17,1.8,0],[dx*.63,y-.5,dz*.64],[dx*1.93,y+.76,dz*1.7],[dx*2.28,y+.97,dz*1.88]],.107,bark,12);
      for(let j=0;j<8;j++){
        const leaf=ellipse(g,mat(['#aa4c99','#db657b','#e997a1'][j%3],.19),dx*(1.43+random())+(random()-.5)*.9,y+.45+random()*.69,dz*(1.5+random())+(random()-.5)*.7,.47+random()*.65,.17+random()*.2,.44+random()*.5);leaf.rotation.y=random()*TAU;
      }
    }
  }
  for(let i=0;i<16;i++){
    const a=(i/16)*TAU,x=sin(a)*41,z=-24+cos(a)*44,y=6+random()*12,s=2+random()*4.2;
    const isle=group(scene,x,y,z);
    mesh(isle,'facet',hills,0,-.75,0,s,s*.69,s*.78).rotation.y=a;
    mesh(isle,'cone',hills,0,-s*.85,0,s*.75,s*1.64,s*.75).rotation.z=PI;
    ellipse(isle,mat('#625181',.18),0,.14,0,s*.78,s*.18,s*.64);
    mushroom(isle,s*.63,'#b466af');
    for(let j=0;j<3;j++)mesh(isle,'facet',lip,(random()-.5)*s,s*.2,(random()-.5)*s,.17,.8,.23);
  }
  for(const [x,z,r,a] of [[0,2,2.9,0],[-9,-9,3.4,-.55],[1,-24,3.2,1.1],[12,-32,3.35,.05],[-1,-37,3.05,-.38]]) arch(scene,x,z,r,a,[stone,brass]);
  for(let i=0;i<44;i++){
    const x=(random()-.5)*52,z=10-random()*62;
    if(trailDist(x,z)<2||wetAt(x,z))continue;
    const g=group(scene,x,height(x,z),z);const scale=.28+random()*.77;
    mesh(g,'facet',hills,0,.17,0,.56*scale,.59*scale,.45*scale).rotation.y=random()*TAU;
    mesh(g,'facet',mat('#ff9eaf',.39),.095,.44*scale,0,.15*scale,.34*scale,.15*scale);
  }
}
function moteCloud(scene,random){
  const count=910, origins=new Float32Array(count*3), rgb=new Float32Array(count*3), phases=new Float32Array(count);
  for(let i=0;i<count;i++){
    const x=(random()-.5)*56,z=14-random()*69;origins.set([x,height(x,z)+.23+random()**2*8,z],i*3);
    c.set(['#ffc88a','#ed88bd','#a8ffe8','#9cc4ff'][i%4]);rgb.set([c.r,c.g,c.b],i*3);phases[i]=random()*TAU;
  }
  const g=new T.BufferGeometry();g.setAttribute('position',new T.BufferAttribute(origins,3));g.setAttribute('aColor',new T.BufferAttribute(rgb,3));g.setAttribute('phase',new T.BufferAttribute(phases,1));
  const u={time:{value:0},beat:{value:0},lift:{value:0}};
  scene.add(new T.Points(g,new T.ShaderMaterial({uniforms:u,transparent:true,depthWrite:false,blending:T.AdditiveBlending,
    vertexShader:`attribute vec3 aColor; attribute float phase; varying vec3 c; varying float a; uniform float time,beat,lift;
    void main(){vec3 p=position+vec3(sin(time*.68+phase),sin(time+phase)*.46+lift*3.,cos(time*.53+phase))*.56; vec4 v=modelViewMatrix*vec4(p,1.);
    gl_Position=projectionMatrix*v;gl_PointSize=clamp((34.+beat*33.)/-v.z,1.,7.);a=(.52+.46*sin(time*2.+phase))*(1.-smoothstep(13.,68.,-v.z));c=aColor;}`,
    fragmentShader:'varying vec3 c; varying float a; void main(){float r=length(gl_PointCoord-.5);gl_FragColor=vec4(c,(1.-smoothstep(.03,.5,r))*a);}' })));
  return u;
}
// The same enamel, brass and diamond shapes link the guardians to the heroine and Crown.
function guardian(parent,x,z,yaw,finish,palette) {
  const alcove=group(parent,x,height(x,z),z); alcove.rotation.y=yaw;
  const base=mat(stone,.06), edge=mat(brass,.21,.43), glaze=mat(palette.enamel,.12);
  const stonework=[[0,.03],[.82,.03],[.86,.11],[.68,.16],[.56,.49],[.66,.54],[.66,.59],[0,.59]];
  lathe(alcove,stonework,base);
  lathe(alcove,[[.59,.485],[.617,.515],[.665,.539],[.665,.561]],edge);
  const badge=group(alcove,0,.323,.651);
  const jewel=mesh(badge,'facet',edge,0,0,0,.137,.171,.067);
  jewel.rotation.y=PI/4;
  mesh(badge,'facet',glaze,0,0,.055,.091,.121,.047).rotation.y=PI/4;
  const archLine=Array.from({length:17},(_,i)=>{
    const a=i*PI/16;return [.78*cos(a),2.3+.72*sin(a),-.39];
  });
  tube(alcove,archLine,.052,edge,32);
  for(const s of [-1,1]) {
    tube(alcove,[[s*.78,.2,-.39],[s*.80,1.25,-.39],[s*.78,2.3,-.39]],.052,edge);
    mesh(alcove,'facet',glaze,s*.78,2.3,-.39,.133,.174,.115);
  }
  mesh(alcove,'facet',mat(palette.jewel,.23),0,3.02,-.39,.095,.16,.09);
  const figure=createFigurine(T,alcove,{finish});
  figure.root.position.y=.59; figure.display(finish);
}
export function scenery(scene) {
  const random=seeded(416071);
  const skyUniforms=sky(scene);field(scene,random);flowerDrifts(scene);const wind=grass(scene,random),water=surface(scene),trailLights=scoreTrail(scene);
  const staticDecor=group(scene);landmarks(staticDecor,random);
  guardian(staticDecor,2.95,5.5,-.43,'petal',finishes[0]);
  guardian(staticDecor,-9.7,-17.8,-.62,'tide',finishes[1]);
  guardian(staticDecor,7.8,-24.45,-.49,'prism',finishes[2]);
  const instruments=[], wings=[], crown=group(scene,0,height(...crownPosition),-44), rings=[];
  const gold=mat('#ffbd78',.4,.4), enamel=mat('#774478',.18,.24), pipe=mat('#f9a8ce',.35,.34);
  function add(kind,x,z,size,degree,color){
    const node=group(scene,x,height(x,z),z); let pivot;
    if(kind==='petal') pivot=flower(node,color,degree,size);
    if(kind==='cap') pivot=mushroom(node,size,color);
    if(kind==='crystal') pivot=crystal(node,size,degree*.8);
    if(kind==='bell'){
      const g=arch(node,0,0,.89,degree*.65,[stone,brass]);g.position.y=0;
      pivot=group(g,0,2.04);tube(pivot,[[0,0,0],[0,-.25,0],[0,-.46,0]],.025,gold,6);
      for(const s of [-1,1])tube(pivot,[[0,-.16,0],[s*.145,-.29,0],[s*.21,-.5,0]],.018,gold,6);
      const bell=lathe(pivot,[[0,0],[.102,0],[.17,-.11],[.19,-.27],[.29,-.34],[.30,-.38],[.26,-.38]],gold);bell.material.side=T.DoubleSide;bell.position.y=-.36;
      ellipse(pivot,pipe,0,-.765,0,.095,.07,.095);
    }
    const radius=kind==='cap'?.75*size:kind==='petal'?.69*size:kind==='bell'?1.02:.66*size;
    const obj={kind,x,z,y:node.position.y,pivot,size,radius,degree,color,angle:0,av:0,flash:0,stamp:-99};
    instruments.push(obj);return obj;
  }
  const floral=['#edabac','#c47792','#c6a7c8','#e8b190','#d897ac'];
  for(const [x,z,s] of [[-1.85,7,1.37],[1.8,5,1.25],[-1.4,3,1.2],[-1,-2,1.38],[2,-3,1.75],[-4,-6,1.6],[-6.8,-4,1.7],[4.3,-6,1.3],[-4.5,1,1.1],[5,3,1.75]]){
    const i=instruments.length;add('petal',x,z,s,i%5,floral[i%5]);
    for(let j=0;j<2;j++){const dx=x+(j?1:-1)*(.83+random()*.55),dz=z+.8+random()*.79;const g=group(staticDecor,dx,height(dx,dz),dz);flower(g,floral[(i+j+1)%5],i+j,.47+random()*.42);}
  }
  for(const [x,z,s] of [[-10,-12,.95],[-13,-15,1.32],[-15,-18,1.02],[-11,-20,1.3],[-14,-24,1.28],[-7,-23,.98],[-17,-13,1.55],[-18,-18,1.16]]) add('cap',x,z,s,instruments.length%5,finishes[1].jewel);
  for(const [x,z,s] of [[2,-23,1.35],[4,-24,1.2],[6,-25,1.63],[9,-27,1.06],[12,-27,1.53],[15,-29,1.66],[9,-32,1.52],[5,-34,1.61],[17,-24,2.01]]) add('crystal',x,z,s,instruments.length%8,'#ad9aff');
  for(const [x,z,i] of [[-4,-9,1],[-18,-22,2],[13,-35,3],[4,-39,4],[-4,-42,5]]) add('bell',x,z,1,i,brass);
  for(let i=0;i<4;i++)mesh(crown,'rod',i%2?gold:enamel,0,i*.13,0,3.45-i*.57,.15,3.45-i*.57);
  const heart=group(crown,0,3.19);
  mesh(heart,prism,prismMat,0,-.74,0,.67,.55,.67);
  mesh(heart,'facet',mat('#ff9aca',.82),0,.26,0,.49,.71,.49);
  for(let i=0;i<5;i++){
    const r=1.22+i*.30;const ring=mesh(heart,'ring',i%2?gold:pipe,0,.12,0,r,r,1.2);rings.push(ring);
    for(let j=0;j<8;j++)mesh(ring,'facet',j%2?pipe:gold,sin(j*TAU/8),cos(j*TAU/8),0,.062,.083,.12);
  }
  for(let i=0;i<10;i++){
    const a=i*TAU/10,x=sin(a)*3.0,z=cos(a)*3.0;
    tube(crown,[[x,.25,z],[x*.98,1.3,z*.98],[x*.81,2.03,z*.81],[x*.62,2.38,z*.62]],.061,gold,13);
    mesh(crown,'facet',pipe,x*.62,2.39,z*.62,.15,.33,.15);
  }
  const mothColors=['#ff8dc7','#ffce70','#65f5dc','#ba8af4'];
  for(let i=0;i<15;i++){
    const a=random()*TAU, x=i<6?sin(a)*7:i<10?-13+sin(a)*7:8+sin(a)*8,z=i<6?-3+cos(a)*8:i<10?-16+cos(a)*8:-27+cos(a)*6;
    const node=group(scene);const pairs=[];
    for(const s of [-1,1]){
      const w=group(node);ellipse(w,mat(mothColors[i%4],.44),s*.137,0,.035,.154,.028,.11).rotation.y=s*.34;
      ellipse(w,mat('#ffe4a9',.34),s*.099,0,-.073,.105,.025,.09);
      ellipse(w,mat('#8261b8',.24),s*.178,.026,.041,.039,.009,.045);pairs.push(w);
    }
    ellipse(node,mat('#4d3662',.19),0,0,0,.022,.034,.156);wings.push({node,pairs,x,z,a});
  }
  batchDecor(staticDecor,scene);
  const motes=moteCloud(scene,random);
  return {skyUniforms,wind,water,trailLights,instruments,wings,heart,rings,motes};
}

// Keep repeated decorations instanced and spatially partitioned for frustum culling.
function batchDecor(root,scene){
  const batches=new Map(), position=new T.Vector3();root.updateMatrixWorld(true);
  root.traverse(node=>{
    if(!node.isMesh)return;
    position.setFromMatrixPosition(node.matrixWorld);
    const key=`${node.geometry.id}:${node.material.id}:${Math.floor(position.x/14)}:${Math.floor(position.z/14)}`;
    if(!batches.has(key))batches.set(key,[]);
    batches.get(key).push(node);
  });
  for(const nodes of batches.values()){
    if(nodes.length<2)continue;
    const {geometry,material}=nodes[0], batch=new T.InstancedMesh(geometry,material,nodes.length);
    nodes.forEach((node,i)=>{batch.setMatrixAt(i,node.matrixWorld);node.removeFromParent();});
    scene.add(batch);
  }
}
