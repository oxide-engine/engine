# The neutral body brought onto the joints of our skeleton -> posed.npz (vertices, faces, weights)
import numpy as np,json,os,tempfile
W=os.environ.get('MANNEQUIN_WORK',os.path.join(tempfile.gettempdir(),'oxide-mannequin')).replace('\\','/')+'/'
d=np.load(W+'mh.npz'); V=d['V'];w=d['w'];F=d['F'];names=[str(x) for x in d['names']]
src={k:(np.array(a),np.array(b)) for k,(a,b) in json.loads(str(d['src'][0])).items()}
U={k:(np.array(a),np.array(b)) for k,(a,b) in json.load(open(W+'skeleton.json')).items()}
n=lambda v:v/np.linalg.norm(v)
def rot(a,b):
    a,b=n(a),n(b); v=np.cross(a,b); c=a@b; K=np.array([[0,-v[2],v[1]],[v[2],0,-v[0]],[-v[1],v[0],0]]); return np.eye(3)+K+K@K/(1+c)
def axis(a,t):
    a=n(a); K=np.array([[0,-a[2],a[1]],[a[2],0,-a[0]],[-a[1],a[0],0]]); return np.eye(3)+np.sin(t)*K+(1-np.cos(t))*K@K
def torso(p):
    z=p[...,2]; k=np.clip((z-.067)/(.523-.067),0,1.4)
    return np.stack([p[...,0]*(.94+.10*np.clip(k,0,1)),p[...,1]*1.05+.03*k,.932+(z-.067)*1.116],-1)
T={}                                                      # bone -> function of the vertices
for b in('pelvis','spine_01','spine_02','spine_03','neck_01','Head'): T[b]=torso
chain={}
def limb(b,R,s_ax,s_r,twist=None):
    h0,t0=src[b]; h1=U[b][0]; d1=n(R@(t0-h0))
    def f(p,h0=h0,h1=h1,R=R,d1=d1):
        q=(p-h0)@R.T; a=q@d1; r=q-a[:,None]*d1
        if twist is not None:
            k=np.clip(a/np.linalg.norm(src[b][1]-src[b][0]),0,1); out=np.empty_like(r)
            c,s=np.cos(twist*k)[:,None],np.sin(twist*k)[:,None]; r=r*c+np.cross(d1,r)*s
        return h1+(a*s_ax)[:,None]*d1+r*s_r
    T[b]=f; chain[b]=R
def L(b): return np.linalg.norm(src[b][1]-src[b][0])
for s in 'lr':
    e={'upperarm':'lowerarm','lowerarm':'hand','hand':'middle_01','thigh':'calf','calf':'foot','foot':'ball'}
    def u(b): return U[f'{b}_{s}'][0]
    def uv(b): return u(e[b])-u(b)
    sh=f'clavicle_{s}'; d0=torso(src[sh][1]); delta=u('upperarm')-d0
    def clav(p,h=torso(src[sh][0]),t=d0,delta=delta):
        q=torso(p); k=np.clip(np.abs(q[:,0]-h[0])/abs(t[0]-h[0]),0,1); k=k*k*(3-2*k); return q+k[:,None]*delta
    T[sh]=clav
    R=np.eye(3)
    for b in('upperarm','lowerarm'):
        k=f'{b}_{s}'; R=rot(R@(src[k][1]-src[k][0]),uv(b))@R; limb(k,R,np.linalg.norm(uv(b))/L(k),1.0)
    k=f'hand_{s}'; Rh=rot(R@(src[k][1]-src[k][0]),uv('hand'))@R
    ax=n(uv('hand')); a=Rh@(src[f'index_01_{s}'][0]-src[f'pinky_01_{s}'][0]); b=u('index_01')-u('pinky_01')
    a-=a@ax*ax; b=b-b@ax*ax; tw=np.arctan2(np.cross(a,b)@ax,a@b); Rh=axis(ax,tw)@Rh
    print(s,'forearm twist',round(np.degrees(tw)))
    limb(k,Rh,np.linalg.norm(uv('hand'))/L(k),1.0); lk=f'lowerarm_{s}'; limb(lk,chain[lk],np.linalg.norm(uv('lowerarm'))/L(lk),1.0,tw)
    for f in('thumb','index','middle','ring','pinky'):
        R=Rh
        for i in(1,2,3):
            k=f'{f}_0{i}_{s}'; v=(U[f'{f}_0{i+1}_{s}'] if i<3 else U[f'{f}_04_leaf_{s}'])[0]-U[k][0]
            R=rot(R@(src[k][1]-src[k][0]),v)@R; limb(k,R,np.linalg.norm(v)/L(k),1.0)
    R=np.eye(3)
    for b in('thigh','calf','foot'):
        k=f'{b}_{s}'; R=rot(R@(src[k][1]-src[k][0]),uv(b))@R; limb(k,R,np.linalg.norm(uv(b))/L(k),1.0)
    k=f'ball_{s}'; limb(k,rot(src[k][1]-src[k][0],np.array([0,-1.,0])),1.1,1.0)
P=np.zeros_like(V)
for j,b in enumerate(names):
    i=w[:,j]>0
    if i.any(): P[i]+=w[i,j:j+1]*T[b](V[i])
used=np.unique(F); print('size',P[used].min(0).round(3),P[used].max(0).round(3))
np.savez(W+'posed.npz',P=P,F=F,w=w,names=names)
