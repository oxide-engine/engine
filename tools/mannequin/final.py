# The mannequin for the engine: light meshes, normals of the dense ones, weights, our skeleton and clips -> mesh.glb
import bpy,sys,os,tempfile,time,json,numpy as np
from mathutils import Vector,bvhtree,kdtree
W=os.environ.get('MANNEQUIN_WORK',os.path.join(tempfile.gettempdir(),'oxide-mannequin')).replace('\\','/')+'/'
t0=time.time(); rng=np.random.default_rng(1)
T=dict(head=2600,ears_l=360,chest=7000,badge=160,pelvis=3600,hipcap_l=500,shoulder_l=1500,upperarm_l=1300,forearm_l=1400,thigh_l=1700,shin_l=1700,elbow_l=480,knee_l=600,kneecap_l=520,foot_l=1700,toe_l=500,sole_l=500,soletoe_l=300,footcore_l=150,hand_l=5000,handplate_l=450,handcore_l=1300,suit=24000)
BONE=dict(head='Head',ears_l='Head',chest='spine_03',badge='spine_03',pelvis='pelvis',hipcap_l='thigh_l',shoulder_l='upperarm_l',upperarm_l='upperarm_l',forearm_l='lowerarm_l',thigh_l='thigh_l',shin_l='calf_l',elbow_l='lowerarm_l',knee_l='calf_l',kneecap_l='calf_l',foot_l='foot_l',sole_l='foot_l',toe_l='ball_l',soletoe_l='ball_l',handplate_l='hand_l')
MAT=lambda n:2 if n.startswith(('ears','badge','elbow','knee_')) else 1 if n.startswith(('suit','sole','footcore','handcore')) else 0
bpy.ops.wm.read_factory_settings(use_empty=True); bpy.ops.import_scene.gltf(filepath=W+'before.glb')
arm=next(o for o in bpy.data.objects if o.type=='ARMATURE'); old=bpy.data.objects['Mannequin']
for o in list(bpy.data.objects):
    if o.name.startswith('Icosphere'): bpy.data.objects.remove(o)
U={b.name:(np.array(b.head_local),np.array(b.tail_local)) for b in arm.data.bones}
d=np.load(W+'posed.npz'); P=d['P']; names=[str(x) for x in d['names']]; used=np.unique(d['F']); bw=d['w'][used]; kd=kdtree.KDTree(len(used))
for i,j in enumerate(used): kd.insert(P[j],i)
kd.balance()
def mesh(n,p,q):
    me=bpy.data.meshes.new(n); k=q.shape[1]; me.vertices.add(len(p)); me.vertices.foreach_set('co',p.astype(np.float32).ravel()); me.loops.add(q.size); me.loops.foreach_set('vertex_index',q.astype(np.int32).ravel()); me.polygons.add(len(q)); me.polygons.foreach_set('loop_start',np.arange(0,q.size,k,dtype=np.int32)); me.update(); me.polygons.foreach_set('use_smooth',np.ones(len(q),bool)); me.validate(); return me
def arrays(me):
    p=np.empty(len(me.vertices)*3,np.float32); me.vertices.foreach_get('co',p); me.calc_loop_triangles(); t=np.empty(len(me.loop_triangles)*3,np.int32); me.loop_triangles.foreach_get('vertices',t); return p.reshape(-1,3),t.reshape(-1,3)
L=[]
for n,tris in T.items():
    z=np.load(f'{W}parts/{n}.npz'); dense=mesh(n,z['p'],z['q']); o=bpy.data.objects.new(n,dense); bpy.context.scene.collection.objects.link(o)
    m=o.modifiers.new('s','SMOOTH'); m.factor=.5; m.iterations=2
    m=o.modifiers.new('d','DECIMATE'); m.ratio=min(1,tris/(2*len(z['q']))); m.use_collapse_triangulate=True
    dg=bpy.context.evaluated_depsgraph_get(); low=bpy.data.meshes.new_from_object(o.evaluated_get(dg)); p,t=arrays(low)
    o.modifiers.remove(o.modifiers['d']); dg.update(); hi=bpy.data.meshes.new_from_object(o.evaluated_get(dg)); hp,_=arrays(hi); hn=np.empty(len(hi.vertices)*3,np.float32); hi.vertex_normals.foreach_get('vector',hn); hn=hn.reshape(-1,3)
    b=bvhtree.BVHTree.FromPolygons(hp.tolist(),[list(x.vertices) for x in hi.polygons]); N=np.empty_like(p)
    for i,v in enumerate(p):
        _,_,f,_=b.find_nearest(v); vs=list(hi.polygons[f].vertices); dd=1/(np.linalg.norm(hp[vs]-v,axis=1)+1e-5); N[i]=(hn[vs]*dd[:,None]).sum(0)
    N/=np.maximum(np.linalg.norm(N,axis=1,keepdims=True),1e-9); bpy.data.objects.remove(o); L.append((n,p,t,N))
print('light',round(time.time()-t0,1),sum(len(t)*(2 if n.endswith('_l') else 1) for n,p,t,N in L),flush=True)
# what nobody can see goes: a face is kept if a ray of it goes further than 3 cm
A=[];k=0;tr=[]
for n,p,t,N in L:
    for s in((1,-1) if n.endswith('_l') else (1,)):
        A.append(p*[s,1,1]); tr.append((t if s==1 else t[:,::-1])+k); k+=len(p)
A=np.concatenate(A); tr=np.concatenate(tr); mid=A[tr].mean(1); tr=tr[~((mid[:,0]<-.0005)&(mid[:,2]<.86))]      # a leg is looked at without the other one
tree=bvhtree.BVHTree.FromPolygons(A.tolist(),tr.tolist())
R=rng.normal(size=(72,3)); R/=np.linalg.norm(R,axis=1,keepdims=True)
def seen(p,t,N):
    far=(p[t].mean(1)[:,0]<0)&(p[t].mean(1)[:,2]<.86)
    q=p[t]; c=q.mean(1); pts=[c]+[.8*q[:,i]+.2*c for i in range(3)]+[.5*(q[:,i]+q[:,i-1])*.9+.1*c for i in range(3)]; g=np.cross(p[t[:,1]]-p[t[:,0]],p[t[:,2]]-p[t[:,0]]); g/=np.maximum(np.linalg.norm(g,axis=1,keepdims=True),1e-12); g[far,0]*=-1; [x.__setitem__((far,0),-x[far,0]) for x in pts[1:]]; c=c.copy(); pts[0]=c.copy(); pts[0][far,0]*=-1; ok=np.zeros(len(t),bool)
    for i in range(len(t)):
        D=[Vector(v) for v in R[(R@g[i])>.12]]
        for c_ in pts:
            o=Vector(c_[i]+g[i]*2e-4)
            if any(tree.ray_cast(o,v,.03)[0] is None for v in D): ok[i]=True; break
    return ok,c
V=[];TR=[];NO=[];MI=[];WE=[];off=0; bones=[b.name for b in arm.data.bones]; bi={b:i for i,b in enumerate(bones)}
def skin(p):
    w=np.zeros((len(p),len(bones)))
    for i,v in enumerate(p):
        for _,j,dd in [x for x in kd.find_n(v,24) if P[used[x[1]]][0]*v[0]>=0 or abs(v[0])<.004 or v[2]>.86][:6]:
            k=1/(dd+.004)**2
            for a in np.nonzero(bw[j])[0]: w[i,bi[names[a]]]+=k*bw[j,a]
    w/=w.sum(1,keepdims=True)
    k=np.clip((.200-np.abs(p[:,0]))/.040,0,1)*np.clip((p[:,2]-1.39)/.03,0,1)       # the arm does not push the suit through the chest
    for s in 'lr': j=bi['upperarm_'+s]; w[:,bi['spine_03']]+=w[:,j]*k; w[:,j]*=1-k
    k=np.clip((.872-p[:,2])/.070,0,1)*(p[:,2]>.60)*(np.abs(p[:,0])<.3); k=(k*k*(3-2*k))[:,None]; leg=np.zeros_like(w); leg[p[:,0]>=0,bi['thigh_l']]=1; leg[p[:,0]<0,bi['thigh_r']]=1
    low=(p[:,2]<.60)[:,None]; return np.where(low,w,w*(1-k)+leg*k)
for n,p,t,N in L:
    ok,c=seen(p,t,N)
    if n in('suit','chest'):                             # a margin: it slides under the shells
        kk=kdtree.KDTree(int(ok.sum())); [kk.insert(x,i) for i,x in enumerate(c[ok])]; kk.balance(); ok=np.array([o or kk.find(x)[2]<(.028 if n=='suit' or x[2]>1.42 else .008) for o,x in zip(ok,c)])
    elif not n.startswith(('footcore','handcore')):
        kk=kdtree.KDTree(int(ok.sum())); [kk.insert(x,i) for i,x in enumerate(c[ok])]; kk.balance(); ok=np.array([o or kk.find(x)[2]<.006 for o,x in zip(ok,c)])
    if n=='chest': ok|=c[:,2]>1.42
    t=t[ok]; u,inv=np.unique(t,return_inverse=True); p,N,t=p[u],N[u],inv.reshape(-1,3)
    if n in BONE: w=np.zeros((len(p),len(bones))); w[:,bi[BONE[n]]]=1
    elif n=='hand_l':                                     # every segment follows its own bone
        adj=np.arange(len(p))
        for _ in range(200):
            m=np.minimum.reduce([adj[t[:,0]],adj[t[:,1]],adj[t[:,2]]]); new=adj.copy()
            for q in range(3): np.minimum.at(new,t[:,q],m)
            if (new==adj).all(): break
            adj=new
        sw=skin(p); w=np.zeros_like(sw); isl=np.unique(adj); print('segments',len(isl))
        for x in isl: m=adj==x; w[m,np.argmax(sw[m].sum(0))]=1
    elif n=='footcore_l': w=np.zeros((len(p),len(bones))); k=np.clip((-.096-p[:,1])/.024,0,1); w[:,bi['ball_l']]=k; w[:,bi['foot_l']]=1-k
    else: w=skin(p)
    for s in((1,-1) if n.endswith('_l') else (1,)):
        ww=w
        if s==-1: ww=np.zeros_like(w); [ww.__setitem__((slice(None),bi[b[:-2]+'_r' if b.endswith('_l') else b]),w[:,bi[b]]) for b in bones if w[:,bi[b]].any()]
        V.append(p*[s,1,1]); NO.append(N*[s,1,1]); TR.append((t if s==1 else t[:,::-1])+off); MI.append(np.full(len(t),MAT(n))); WE.append(ww); off+=len(p)
    print(n,len(t),end='; ',flush=True)
V=np.concatenate(V);NO=np.concatenate(NO);TR=np.concatenate(TR);MI=np.concatenate(MI);WE=np.concatenate(WE); print('\ntotal',len(TR),'triangles',len(V),'vertices',round(time.time()-t0,1))
i=np.argsort(-WE,1)[:,:4]; w4=np.take_along_axis(WE,i,1); w4[w4<.02]=0; w4/=w4.sum(1,keepdims=True)
me=mesh('Mannequin',V,TR); me.polygons.foreach_set('material_index',MI.astype(np.int32)); me.normals_split_custom_set_from_vertices(NO.tolist())
for n,c,r in(('M_Main',(.62,.58,.54,1),.42),('M_Joints',(.022,.019,.018,1),.62),('M_Accent',(.708,.056,.008,1),.38)):
    for x in bpy.data.materials: x.name=x.name+'_old' if x.name==n else x.name
    m=bpy.data.materials.new(n); m.use_nodes=True; b=m.node_tree.nodes['Principled BSDF']; b.inputs['Base Color'].default_value=c; b.inputs['Roughness'].default_value=r; m.diffuse_color=c; me.materials.append(m)
old.name='old'; o=bpy.data.objects.new('Mannequin',me); bpy.context.scene.collection.objects.link(o); o.parent=old.parent; o.matrix_world=old.matrix_world.copy()
for k,b in enumerate(bones):
    g=o.vertex_groups.new(name=b)
    for c in range(4):
        for v in np.nonzero((i[:,c]==k)&(w4[:,c]>0))[0]: g.add([int(v)],float(w4[v,c]),'REPLACE')
m=o.modifiers.new('Armature','ARMATURE'); m.object=arm; bpy.data.objects.remove(old)
bpy.context.view_layer.objects.active=o; o.select_set(True); bpy.ops.object.mode_set(mode='EDIT'); bpy.ops.mesh.select_all(action='SELECT'); bpy.ops.uv.smart_project(angle_limit=1.15,island_margin=.003); bpy.ops.object.mode_set(mode='OBJECT')
bpy.ops.wm.save_as_mainfile(filepath=W+'mannequin.blend')
bpy.ops.export_scene.gltf(filepath=W+'mesh.glb',export_animation_mode='ACTIONS',export_force_sampling=False,export_optimize_animation_size=False,export_yup=True)
print('done',round(time.time()-t0,1),os.path.getsize(W+'mesh.glb'))
