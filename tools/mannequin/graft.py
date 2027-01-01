# Puts the new mesh in the model of before: its skeleton, its rest pose and its clips stay as they are, byte by byte.
#   python graft.py <old.glb> <new.glb> <out.glb>
import json,struct,sys,numpy as np
def read(f):
    b=open(f,'rb').read(); n=struct.unpack('<I',b[12:16])[0]; return json.loads(b[20:20+n]),b[28+n:]
CT={5120:np.int8,5121:np.uint8,5122:np.int16,5123:np.uint16,5125:np.uint32,5126:np.float32}; NC={'SCALAR':1,'VEC2':2,'VEC3':3,'VEC4':4,'MAT4':16}
def acc(g,b,i):
    a=g['accessors'][i]; v=g['bufferViews'][a['bufferView']]; c=NC[a['type']]; t=np.dtype(CT[a['componentType']]); o=v.get('byteOffset',0)+a.get('byteOffset',0); s=v.get('byteStride') or c*t.itemsize
    return np.stack([np.frombuffer(b,t,c,o+k*s) for k in range(a['count'])]) if s!=c*t.itemsize else np.frombuffer(b,t,a['count']*c,o).reshape(-1,c)
old,ob=read(sys.argv[1]); new,nb=read(sys.argv[2])
oj=[old['nodes'][j]['name'] for j in old['skins'][0]['joints']]; nj=[new['nodes'][j]['name'] for j in new['skins'][0]['joints']]; remap=np.array([oj.index(x) for x in nj],np.uint8)
keep=set(a for s in old['skins'] for a in [s.get('inverseBindMatrices')] if a is not None)|{x for an in old['animations'] for s in an['samplers'] for x in(s['input'],s['output'])}
out=bytearray(); views=[]; accs=[]; am={}
def put(data,target=None):
    while len(out)%4: out.append(0)
    v={'buffer':0,'byteOffset':len(out),'byteLength':len(data)}; out.extend(data)
    if target: v['target']=target
    views.append(v); return len(views)-1
for i in sorted(keep):
    a=dict(old['accessors'][i]); v=old['bufferViews'][a['bufferView']]; assert not a.get('byteOffset') and not v.get('byteStride')
    o=v.get('byteOffset',0); a['bufferView']=put(ob[o:o+v['byteLength']]); am[i]=len(accs); accs.append(a)
for s in old['skins']: s['inverseBindMatrices']=am[s['inverseBindMatrices']]
for an in old['animations']:
    for s in an['samplers']: s['input']=am[s['input']]; s['output']=am[s['output']]
mesh=next(m for m in new['meshes'] if m['name'].startswith('Mannequin')); mats=[]; prims=[]
def add(x,ct,ty,target,mm=False,norm=False):
    a={'bufferView':put(x.tobytes(),target),'componentType':ct,'count':len(x),'type':ty}
    if mm: a['min']=x.min(0).tolist(); a['max']=x.max(0).tolist()
    if norm: a['normalized']=True
    accs.append(a); return len(accs)-1
for p in mesh['primitives']:
    A=p['attributes']; P=acc(new,nb,A['POSITION']).astype(np.float32); N=acc(new,nb,A['NORMAL']).astype(np.float32); T=acc(new,nb,A['TEXCOORD_0']).astype(np.float32); J=remap[acc(new,nb,A['JOINTS_0'])]; w=acc(new,nb,A['WEIGHTS_0']).astype(np.float32); I=acc(new,nb,p['indices']).astype(np.uint32)
    J=np.where(w>0,J,0).astype(np.uint8); w=w/w.sum(1,keepdims=True); small=len(P)<65536
    m=new['materials'][p['material']]; m={k:m[k] for k in('name','pbrMetallicRoughness') if k in m}; mats.append(m)
    prims.append({'attributes':{'POSITION':add(P,5126,'VEC3',34962,True),'NORMAL':add(N,5126,'VEC3',34962),'TEXCOORD_0':add(T,5126,'VEC2',34962),'JOINTS_0':add(J,5121,'VEC4',34962),'WEIGHTS_0':add(w.astype(np.float32),5126,'VEC4',34962)},'indices':add(I.astype(np.uint16) if small else I,5123 if small else 5125,'SCALAR',34963),'material':len(mats)-1})
i=next(k for k,m in enumerate(old['meshes']) if m['name']=='Mannequin'); old['meshes'][i]={'name':'Mannequin','primitives':prims}; old['materials']=mats
old['accessors']=accs; old['bufferViews']=views; old['buffers']=[{'byteLength':len(out)}]; [old.pop(k,None) for k in('textures','images','samplers')]
j=json.dumps(old,separators=(',',':')).encode(); j+=b' '*(-len(j)%4); out+=b'\0'*(-len(out)%4)
open(sys.argv[3],'wb').write(struct.pack('<III',0x46546C67,2,28+len(j)+len(out))+struct.pack('<II',len(j),0x4E4F534A)+j+struct.pack('<II',len(out),0x004E4942)+bytes(out)); print('written',28+len(j)+len(out),'bytes',[(m['name'],m.get('pbrMetallicRoughness')) for m in mats],[accs[p['indices']]['count']//3 for p in prims])
