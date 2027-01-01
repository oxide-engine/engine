# blender -b mannequin.blend -P poses.py -- out.jpg clip:fraction:angle ...
import bpy,sys,math
from mathutils import Vector
a=sys.argv[sys.argv.index('--')+1:]; out=a[0]; s=bpy.context.scene
arm=next(o for o in bpy.data.objects if o.type=='ARMATURE')
s.render.engine='BLENDER_EEVEE'; s.eevee.taa_render_samples=24; s.render.resolution_x=640; s.render.resolution_y=900; s.view_settings.view_transform='AgX'
w=bpy.data.worlds.new('w'); s.world=w; w.use_nodes=True; w.node_tree.nodes['Background'].inputs[0].default_value=(.55,.57,.6,1); w.node_tree.nodes['Background'].inputs[1].default_value=.55
def light(rot,e,c): l=bpy.data.lights.new('l','SUN'); l.energy=e; l.color=c; l.angle=.15; o=bpy.data.objects.new('l',l); s.collection.objects.link(o); o.rotation_euler=rot
light((.85,.1,.6),3.2,(1,.96,.9)); light((1.2,0,-2.3),1.6,(.8,.88,1))
g=bpy.data.meshes.new('g'); g.from_pydata([(-9,-9,0),(9,-9,0),(9,9,0),(-9,9,0)],[],[(0,1,2,3)]); m=bpy.data.materials.new('g'); m.use_nodes=True; m.node_tree.nodes['Principled BSDF'].inputs['Base Color'].default_value=(.22,.22,.23,1); g.materials.append(m); s.collection.objects.link(bpy.data.objects.new('g',g))
cam=bpy.data.objects.new('c',bpy.data.cameras.new('c')); s.collection.objects.link(cam); s.camera=cam; cam.data.lens=70
for i,x in enumerate(a[1:]):
    n,f,an,*z=x.split(':')
    if n=='rest': arm.animation_data.action=None; [setattr(b,'matrix_basis',b.matrix_basis.Identity(4)) for b in arm.pose.bones]
    else:
        act=next(k for k in bpy.data.actions if k.name.startswith(n)); arm.animation_data_create(); arm.animation_data.action=act
        if act.slots: arm.animation_data.action_slot=act.slots[0]
        r=act.frame_range; s.frame_set(int(r[0]+(r[1]-r[0])*float(f)))
    bpy.context.view_layer.update(); h=arm.matrix_world@arm.pose.bones['spine_01'].head; c=Vector((h.x,h.y,h.z-.12 if h.z>.7 else h.z+.1)); D=4.3
    if z: c=arm.matrix_world@arm.pose.bones[z[0]].head; D=float(z[1])
    r=math.radians(float(an)-90); d=Vector((math.cos(r),math.sin(r),.16)).normalized(); cam.location=c+d*D; cam.rotation_euler=(-d).to_track_quat('-Z','Y').to_euler(); s.render.filepath=f'{out}.{i}.png'; bpy.ops.render.render(write_still=True)
