# Shells, joints and undersuit of the mannequin.  blender -b -P parts.py -- [part ...] -> parts/<name>.npz (dense meshes)
import sys,os,json,time,tempfile,numpy as np,openvdb as vdb
W=os.environ.get('MANNEQUIN_WORK',os.path.join(tempfile.gettempdir(),'oxide-mannequin')).replace('\\','/')+'/'
os.makedirs(W+'cache',exist_ok=True); os.makedirs(W+'parts',exist_ok=True)
d=np.load(W+'posed.npz'); P=d['P'].astype(np.float32); F=d['F']; U={k:np.array(v[0]) for k,v in json.load(open(W+'skeleton.json')).items()}
tri=F[F[:,2]==F[:,3]][:,:3].astype(np.uint32); quad=F[F[:,2]!=F[:,3]].astype(np.uint32)
class Win:
    """A box of space, sampled every v metres."""
    def __init__(s,lo,hi,v=.0015):
        s.v=v; s.i0=np.floor(np.array(lo)/v).astype(int); s.n=np.ceil(np.array(hi)/v).astype(int)-s.i0
        a=[((s.i0[k]+np.arange(s.n[k]))*v).astype(np.float32) for k in range(3)]; s.X,s.Y,s.Z=np.meshgrid(*a,indexing='ij',sparse=True)
    def body(s,blur=0,half=40):
        import hashlib
        key=W+'cache/'+hashlib.md5(repr((s.v,s.i0.tolist(),s.n.tolist(),blur,half)).encode()+P.tobytes()).hexdigest()+'.npy'
        if os.path.exists(key): return np.load(key)
        g=vdb.FloatGrid.createLevelSetFromPolygons(P,triangles=tri,quads=quad,transform=vdb.createLinearTransform(s.v),halfWidth=half)
        A=np.zeros(s.n,np.float32); g.copyToArray(A,ijk=tuple(int(x) for x in s.i0)); A=gauss(A,blur/s.v) if blur else A; np.save(key,A); return A
    def mesh(s,A,name,**kw):
        A=np.broadcast_to(A,s.n).astype(np.float32).copy(); b=3*s.v; A=np.clip(A,-b,b)
        for ax in range(3):                               # closed at the walls of the box
            i=[slice(None)]*3; i[ax]=0; A[tuple(i)]=b; i[ax]=-1; A[tuple(i)]=b
        g=vdb.FloatGrid(b); g.copyFromArray(A,ijk=tuple(int(x) for x in s.i0)); g.transform=vdb.createLinearTransform(s.v)
        p,q=g.convertToQuads(0.0); gr=np.gradient(A,s.v); ij=np.clip(np.round(p/s.v).astype(int)-s.i0,0,s.n-1)
        np.savez(f'{W}parts/{name}.npz',p=p,q=q,**kw); print(name,len(q),flush=True)
def gauss(A,sg):
    r=int(3*sg+1); k=np.exp(-.5*(np.arange(-r,r+1)/sg)**2); k=(k/k.sum()).astype(np.float32)
    for ax in range(3):
        B=np.moveaxis(np.pad(A,[(r,r) if i==ax else (0,0) for i in range(3)],'edge'),ax,0); n=A.shape[ax]; O=k[r]*B[r:r+n]
        for j in range(1,r+1): O+=k[r+j]*(B[r-j:r-j+n]+B[r+j:r+j+n])
        A=np.ascontiguousarray(np.moveaxis(O,0,ax))
    return A
def rmax(a,b,r): return np.minimum(-r,np.maximum(a,b))+np.sqrt(np.maximum(r+a,0)**2+np.maximum(r+b,0)**2)
def rmin(a,b,r): return -rmax(-a,-b,r)
def smin(a,b,k): h=np.clip(.5+.5*(b-a)/k,0,1); return b+(a-b)*h-k*h*(1-h)
def groove(p,g,w=.0016,depth=.0026): return p+depth*np.exp(-(g/(w*1.15))**2)
def plane(w,o,n): n=np.array(n,float); n/=np.linalg.norm(n); return (w.X-o[0])*n[0]+(w.Y-o[1])*n[1]+(w.Z-o[2])*n[2]
def ell(w,c,r):
    a=np.sqrt(((w.X-c[0])/r[0])**2+((w.Y-c[1])/r[1])**2+((w.Z-c[2])/r[2])**2); b=np.sqrt(((w.X-c[0])/r[0]**2)**2+((w.Y-c[1])/r[1]**2)**2+((w.Z-c[2])/r[2]**2)**2); return a*(a-1)/np.maximum(b,1e-4)
def sq(w,c,r,e):
    q=[np.abs(w.X-c[0])/r[0],np.abs(w.Y-c[1])/r[1],np.abs(w.Z-c[2])/r[2]]; a=(q[0]**e+q[1]**e+q[2]**e)**(1/e); m=np.maximum(a,1e-3)
    g=np.sqrt(sum(((q[i]/m)**(e-1)/r[i])**2 for i in range(3))); return (a-1)/np.maximum(g,1.)
def cyl(w,c,ax,r,h,b=.002):
    q=[w.X-c[0],w.Y-c[1],w.Z-c[2]]; o=[q[i] for i in range(3) if i!=ax]; return rmax(np.sqrt(o[0]**2+o[1]**2)-r,np.abs(q[ax])-h,b)
def shell(out,inn,cut,r=.0035): return np.maximum(rmax(out,cut,r),-inn)
parts={}
def part(f): parts[f.__name__]=f; return f
@part
def head():
    w=Win((-.12,-.17,1.50),(.12,.15,1.81)); a=smin(ell(w,(0,.004,1.697),(.0765,.098,.0885)),ell(w,(0,-.036,1.632),(.060,.064,.078)),.06)
    neck=plane(w,(0,.02,1.578),(0,.42,-1)); a=rmax(a,neck,.006); inn=a+.006
    a=groove(a,plane(w,(0,-.012,1.66),(0,1,.30)),.0014,.0022)     # the mask in front
    for s in(-1,1): a=np.maximum(a,-cyl(w,(s*.083,.016,1.665),0,.0235,.012,.001))
    w.mesh(a,'head')
@part
def ears():
    w=Win((.05,-.03,1.62),(.10,.06,1.71),.001); a=cyl(w,(.066,.016,1.665),0,.0215,.0115,.003); a=np.maximum(a,-cyl(w,(.080,.016,1.665),0,.013,.004,.001)); w.mesh(a,'ears_l')
@part
def chest():
    w=Win((-.24,-.19,1.12),(.24,.19,1.53)); b=w.body(.018); X=np.abs(w.X)
    form=sq(w,(0,-.004,1.335),(.166,.121,.205),2.7); out=smin(b-.009,form,.025)
    cut=1.188+.030*np.exp(-(w.X/.085)**2)-w.Z; neck=.077-np.sqrt((w.X*.92)**2+(w.Y+.004)**2+((w.Z-1.505)*.9)**2)
    arm=X-(.146+.026*np.clip((w.Z-1.43)/.04,-.45,1)); arm=rmin(arm,w.Z-1.312,.012)
    reg=rmax(rmax(cut,neck,.012),arm,.014); a=shell(out,b-.001,reg,.005)
    a=groove(a,np.where(w.Y<0,w.Z-1.300-.45*np.maximum(X-.05,0),w.Z-1.345),.0015,.0025); a=groove(a,np.where(w.Z>np.where(w.Y<0,1.300+.45*np.maximum(X-.05,0),1.345),X-.070-.25*np.clip(w.Z-1.32,0,.2),1),.0015,.0025)
    w.mesh(a,'chest')
    k=Win((-.03,-.20,1.38),(.03,-.05,1.44),.001); o=smin(k.body(.018,60)-.009,sq(k,(0,-.004,1.335),(.166,.121,.205),2.7),.025)
    r=np.sqrt(k.X**2+(k.Z-1.412)**2); k.mesh(rmax(np.abs(o)-.0022,np.maximum(r-.013,.0065-r),.001),'badge')
@part
def pelvis():
    w=Win((-.23,-.19,.78),(.23,.20,1.10)); b=w.body(.016); X=np.abs(w.X); out=smin(b-.009,sq(w,(0,.006,.985),(.160,.116,.085),2.7),.025)
    top=w.Z-(1.048-.014*np.exp(-(w.X/.08)**2)); belt=.962-w.Z; plate=np.maximum(X-.034-.34*np.clip(w.Z-.86,0,.2),.868-w.Z)
    a=shell(out,b-.001,rmax(top,smin(belt,plate,.03),.008),.005); a=groove(a,w.Z-1.014,.0015,.0025); a=groove(a,np.where(w.Z<1.014,X-.072,1),.0015,.0025); w.mesh(a,'pelvis')
    c=U['thigh_l']; w=Win((.10,-.08,.84),(.21,.08,1.0),.0012); b=w.body(.010,60); r=np.sqrt((w.Y-.004)**2+(w.Z-.905)**2); o=b-.016
    a=rmax(rmax(o,r-.046,.006),-(b+.004),.001); a=groove(a,r-.030,.0015,.0025); w.mesh(a,'hipcap_l')
@part
def shoulder():
    c=U['upperarm_l']; w=Win((.10,-.06,1.33),(.32,.19,1.56)); b=w.body(.008); out=smin(ell(w,(c[0]+.012,c[1]-.002,c[2]+.002),(.073,.069,.071)),b-.010,.02)
    a=shell(out,np.minimum(b-.001,out+.007),rmax(rmax(plane(w,(.152,0,1.44),(-1,0,.22)),w.X-.262,.008),plane(w,(.2,0,1.398),(.25,0,-1)),.012),.0035); a=groove(a,plane(w,(.232,0,1.44),(1,0,.0)),.0014,.0023); w.mesh(a,'shoulder_l')
def sleeve(name,lo,hi,ax,a0,a1,off=.008,blur=.006,lines=()):
    w=Win(lo,hi); b=w.body(blur); c=[w.X,w.Y,w.Z][ax]; a=shell(b-off,b-.001,np.maximum(np.maximum(a0(w)-c,c-a1(w)),.0020-w.X),.0035)
    for l in lines: a=groove(a,l(w),.0014,.0023)
    w.mesh(a,name)
@part
def upperarm(): sleeve('upperarm_l',(.24,-.02,1.35),(.47,.16,1.53),0,lambda w:.272+0*w.X,lambda w:.424+.0*w.X,.009,lines=[lambda w:w.X-.408])
@part
def forearm(): sleeve('forearm_l',(.47,-.02,1.35),(.74,.16,1.53),0,lambda w:.508+.016*np.clip((w.Y-.07)*20,-1,1)*-1,lambda w:.706+0*w.X,.008,lines=[lambda w:w.X-.690,lambda w:np.where(w.Z>1.44,w.Y-.068,1)])
@part
def thigh(): sleeve('thigh_l',(.0,-.13,.55),(.22,.15,.95),2,lambda w:.592+.014*np.clip(-w.Y*20,-1,1),lambda w:.792+.50*np.clip(w.X-.045,0,.14),.008,.010,[lambda w:w.Z-.618-.014*np.clip(-w.Y*20,-1,1),lambda w:np.where(w.Y<0,w.X-.115-.10*(w.Z-.7),1)])
@part
def shin(): sleeve('shin_l',(.0,-.09,.10),(.19,.14,.52),2,lambda w:.142+.0*w.X,lambda w:.474-.020*np.clip(w.Y*20,-1,1),.008,.008,[lambda w:w.Z-.160,lambda w:np.where(w.Y<.01,np.abs(w.X-.089)-.016-.03*np.clip(w.Z-.2,0,.3),1)])
@part
def joints():
    c=U['lowerarm_l']; w=Win((c[0]-.05,c[1]-.05,c[2]-.06),(c[0]+.05,c[1]+.05,c[2]+.06),.001); a=cyl(w,c,2,.0270,.0415,.004); a=np.maximum(a,-(np.maximum(np.abs(np.sqrt((w.X-c[0])**2+(w.Y-c[1])**2)-.0170)-.0016,.038-np.abs(w.Z-c[2])))); w.mesh(a,'elbow_l')
    c=U['calf_l']; w=Win((c[0]-.08,c[1]-.06,c[2]-.06),(c[0]+.08,c[1]+.06,c[2]+.06),.001); c=c+np.array([0,.006,0]); a=cyl(w,c,0,.0350,.0590,.005); a=np.maximum(a,-(np.maximum(np.abs(np.sqrt((w.Z-c[2])**2+(w.Y-c[1])**2)-.0225)-.0018,.055-np.abs(w.X-c[0])))); w.mesh(a,'knee_l')
@part
def kneecap():
    c=U['calf_l']; w=Win((c[0]-.06,-.10,c[2]-.08),(c[0]+.06,.06,c[2]+.08),.001); y=w.Y-c[1]-.006; z=w.Z-c[2]; r=np.sqrt(y*y+z*z)
    bulge=.0585-3.2*(w.X-c[0])**2; side=np.maximum(-y*.53-np.abs(z)*.0-1,np.abs(z)*.60+y*.80); a=rmax(rmax(r-bulge,np.abs(w.X-c[0])-.036,.006),side,.006); a=rmax(a,-(r-bulge+.009),.001); a=groove(a,np.abs(w.X-c[0])-.022,.0013,.0022); w.mesh(a,'kneecap_l')
@part
def foot():
    w=Win((.02,-.24,-.01),(.16,.12,.17)); x=w.X-.090-.030*np.clip(-w.Y-.02,0,.2)*.6; y=w.Y
    half=.0305+.0155*np.exp(-((y+.115)/.075)**2)+.0025*np.exp(-((y-.05)/.04)**2); plan=np.sqrt(np.maximum(np.abs(x)-half+.03,0)**2+(np.maximum(np.maximum(-.185-y+.03,y-.082+.03),0))**2)-.03
    t=np.clip((y+.19)/.20,0,1); top=.046+.070*(t*t*(3-2*t))-.016*(np.abs(x)/.05)**2
    up=rmax(plan,w.Z-top,.022); ank=np.sqrt(((w.X-.089)/.9)**2+(w.Y-.036)**2)-.041; up=smin(up,rmax(ank,np.abs(w.Z-.085)-.038,.01),.03)
    col=np.sqrt(((w.X-.089)/.9)**2+(w.Y-.036)**2)-.0345; up=np.maximum(up,-np.maximum(col,.095-w.Z)); sole=w.Z-.0165-.006*np.clip(-(y+.12)*12,0,1)
    a=rmax(up,-(sole),.0025); split=plane(w,(0,-.108,0),(0,1,.25)); lace=np.where(w.Z>.05,np.abs(x)-.0215,1)
    a=groove(a,lace,.0013,.0022); a=groove(a,plane(w,(0,.03,0),(0,1,-.25)),.0013,.0022); w.mesh(np.maximum(a,-split+.0016),'foot_l'); w.mesh(rmax(a,split+.0016,.002),'toe_l')
    s=rmax(rmax(plan-.0025,sole+.0012,.002),-(w.Z-.001),.003); s=np.maximum(s,-np.maximum(np.abs(((y*100)%1.6)-.8)/100-.0012,w.Z-.0045)); w.mesh(rmax(s,-split,.001),'sole_l'); w.mesh(rmax(s,split,.001),'soletoe_l')
    inn=rmax(up+.004,-(sole-.0015),.004); w.mesh(np.maximum(inn,np.abs(split)-.012),'footcore_l')
@part
def hand():
    w=Win((.70,-.06,1.33),(1.0,.15,1.48),.0009); b=w.body(.0016,30); c=U['hand_l']; gaps=np.full((1,1,1),1.,np.float32); g=1.
    a=b-.0030; pts=np.stack(np.broadcast_arrays(w.X,w.Y,w.Z),-1).reshape(-1,3); near=np.full(len(pts),9.,np.float32); own=np.full(len(pts),1.,np.float32)
    def seg(p,q):
        v=q-p; t=np.clip((pts-p)@v/(v@v),0,1); return np.linalg.norm(pts-p-t[:,None]*v,axis=1),(pts-p)@(v/np.linalg.norm(v))
    for f in('thumb','index','middle','ring','pinky'):
        j=[U[f'{f}_0{i}_l'] for i in(1,2,3)]+[U[f'{f}_04_leaf_l']]
        for i in range(3):
            dd,al=seg(j[i],j[i+1]); gp=np.abs(al)-.0022; m=dd<near; near=np.where(m,dd,near)
            o=gp if not(i==0 and f=='thumb') else np.full_like(gp,1.); nx=np.abs(al-np.linalg.norm(j[i+1]-j[i]))-.0022 if i<2 else 1.
            own=np.where(m,np.minimum(o,nx),own)
    own=np.where(near>.016,1.,own).reshape(w.n); wrist=w.X-(c[0]-.004)
    out=rmax(np.maximum(a,-own),-(wrist),.002)
    palm=rmax(rmax(b-.0058,np.abs(w.X-.802)-.045,.003),-(w.Z-1.441),.003); palm=rmax(palm,np.abs(w.Y-.072)-.041,.006)
    w.mesh(out,'hand_l'); w.mesh(np.maximum(palm,-(b-.0005)),'handplate_l'); w.mesh(np.maximum(b+.0034,-(wrist-.0)) ,'handcore_l')
@part
def suit():
    w=Win((-.76,-.19,.06),(.76,.19,1.66),.0022); b=w.body(.006,26); X=np.abs(w.X)
    rib=lambda t,p,dp:dp*(.5+.5*np.cos(2*np.pi*t/p)); on=lambda t,a,b,s=.012:np.clip((t-a)/s,0,1)*np.clip((b-t)/s,0,1)
    r=rib(w.Z,.0195,.0045)*on(w.Z,1.055,1.20)*(X<.2)+rib(w.Z,.0160,.0030)*on(w.Z,1.49,1.585)*(X<.12)+rib(X,.0140,.0018)*on(X,.425,.505)+rib(X,.0115,.0018)*on(X,.712,.738)+rib(w.Z,.0160,.0028)*on(w.Z,.480,.590)*(X<.25)+rib(w.Z,.0115,.0018)*on(w.Z,.108,.140)
    a=b+.0025+r; a=rmax(a,.0035-X-np.clip(w.Z-.835,0,1)*3,.006); a=rmax(a,X-.742,.003); a=rmax(a,.092-w.Z,.003); a=rmax(a,w.Z-1.64,.004); a=rmax(a,np.minimum(np.sqrt((w.X/.060)**2+((w.Y-.012-.10*(1.56-w.Z))/.066)**2)*.06-.06,w.Z-1.535),.004); a=rmax(a,np.where(w.Z<.150,np.sqrt((X-.089)**2+(w.Y-.036)**2)-.0335-.35*np.clip(w.Z-.112,0,1),-1),.003); w.mesh(a,'suit')
want=sys.argv[sys.argv.index('--')+1:] if '--' in sys.argv else []
for k,f in parts.items():
    if not want or k in want: t=time.time(); f(); print(' ',k,round(time.time()-t,1),'s',flush=True)
