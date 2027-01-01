# The neutral body, in the rest pose of the engine's skeleton.  blender -b -P body.py
import bpy,json,os,tempfile,numpy as np
from mathutils import Matrix,Vector
W=os.environ.get('MANNEQUIN_WORK',os.path.join(tempfile.gettempdir(),'oxide-mannequin')).replace('\\','/')+'/'
MH=W+'mh/'
V=[];F=[];grp=None
for l in open(MH+'base.obj'):
    if l.startswith('v '): V.append([float(x) for x in l.split()[1:4]])
    elif l.startswith('g '): grp=l.split()[1]
    elif l.startswith('f ') and grp=='body': F.append([int(x.split('/')[0])-1 for x in l.split()[1:]])
V=np.array(V)
def target(n,k):
    for l in open(MH+n+'.target'):
        if l[0]=='#' or not l.strip(): continue
        i,x,y,z=l.split(); V[int(i)]+=k*np.array([float(x),float(y),float(z)])
for g,k in(('male',.68),('female',.32)):
    for r in('african','asian','caucasian'): target(f'{r}-{g}-young',k/3)
    target(f'universal-{g}-young-maxmuscle-averageweight',k*.35)
V=V*.1; V=np.stack([V[:,0],-V[:,2],V[:,1]],1)          # metres, front -Y, up Z
sk=json.load(open(MH+'default.mhskel')); J={k:V[v].mean(0) for k,v in sk['joints'].items()}
wt=json.load(open(MH+'weights.mhw'))['weights']
bpy.ops.wm.read_factory_settings(use_empty=True); bpy.ops.import_scene.gltf(filepath=W+'before.glb')
arm=[o for o in bpy.data.objects if o.type=='ARMATURE'][0]
U={b.name:(np.array(arm.matrix_world@b.head_local),np.array(arm.matrix_world@b.tail_local)) for b in arm.data.bones}
json.dump({k:[a.tolist(),b.tolist()] for k,(a,b) in U.items()},open(W+'skeleton.json','w'))
def mh(b,e): return J[sk['bones'][b][e]]
M={}                                                     # MakeHuman bone -> ours
def m(o,*n):
    for x in n: M[x]=o
m('pelvis','root','pelvis.L','pelvis.R','spine05'); m('spine_01','spine04'); m('spine_02','spine03'); m('spine_03','spine02','spine01','breast.L','breast.R')
m('neck_01','neck01','neck02','neck03')
for s in 'lr':
    S=s.upper()
    m(f'clavicle_{s}',f'clavicle.{S}',f'shoulder01.{S}'); m(f'upperarm_{s}',f'upperarm01.{S}',f'upperarm02.{S}'); m(f'lowerarm_{s}',f'lowerarm01.{S}',f'lowerarm02.{S}')
    m(f'hand_{s}',f'wrist.{S}',*[f'metacarpal{i}.{S}' for i in(1,2,3,4)])
    for i,f in enumerate(('thumb','index','middle','ring','pinky'),1):
        for k in(1,2,3): m(f'{f}_0{k}_{s}',f'finger{i}-{k}.{S}')
    m(f'thigh_{s}',f'upperleg01.{S}',f'upperleg02.{S}'); m(f'calf_{s}',f'lowerleg01.{S}',f'lowerleg02.{S}'); m(f'foot_{s}',f'foot.{S}')
    for i in range(1,6):
        for k in(1,2,3): m(f'ball_{s}',f'toe{i}-{k}.{S}')
names=sorted(set(M.values()))+['Head']; idx={n:i for i,n in enumerate(names)}
w=np.zeros((len(V),len(names)))
for b,l in wt.items():
    j=idx[M.get(b,'Head')]
    for i,x in l: w[i,j]+=x
w/=np.maximum(w.sum(1,keepdims=True),1e-9)
# where each of our bones is in the MakeHuman body
src={}
for s in 'lr':
    S=s.upper()
    src[f'clavicle_{s}']=(mh('clavicle.'+S,'head'),mh('upperarm01.'+S,'head')); src[f'upperarm_{s}']=(mh('upperarm01.'+S,'head'),mh('lowerarm01.'+S,'head'))
    src[f'lowerarm_{s}']=(mh('lowerarm01.'+S,'head'),mh('wrist.'+S,'head')); src[f'hand_{s}']=(mh('wrist.'+S,'head'),mh('finger3-1.'+S,'head'))
    for i,f in enumerate(('thumb','index','middle','ring','pinky'),1):
        for k in(1,2,3): src[f'{f}_0{k}_{s}']=(mh(f'finger{i}-{k}.{S}','head'),mh(f'finger{i}-{k}.{S}','tail'))
    src[f'thigh_{s}']=(mh('upperleg01.'+S,'head'),mh('lowerleg01.'+S,'head')); src[f'calf_{s}']=(mh('lowerleg01.'+S,'head'),mh('foot.'+S,'head'))
    src[f'foot_{s}']=(mh('foot.'+S,'head'),mh('toe2-1.'+S,'head')); src[f'ball_{s}']=(mh('toe2-1.'+S,'head'),mh('toe2-3.'+S,'tail'))
np.savez(W+'mh.npz',V=V,w=w,F=np.array([f if len(f)==4 else f+[f[2]] for f in F]),names=names,src=np.array([json.dumps({k:[a.tolist(),b.tolist()] for k,(a,b) in src.items()})]))
