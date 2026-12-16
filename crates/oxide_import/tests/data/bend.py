# Makes bend.fbx, the skinned and animated FBX of the import tests:
# blender -b --factory-startup --python bend.py -- bend.fbx
import bpy, sys, math
out = sys.argv[sys.argv.index("--")+1]
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_cylinder_add(vertices=8, radius=0.1, depth=2.0, location=(0,0,1))
body = bpy.context.object; body.name = "Arm"
bpy.ops.object.mode_set(mode='EDIT'); bpy.ops.mesh.subdivide(number_cuts=6); bpy.ops.object.mode_set(mode='OBJECT')
mat = bpy.data.materials.new("Skin"); mat.diffuse_color = (0.8, 0.3, 0.2, 1); body.data.materials.append(mat)
bpy.ops.object.armature_add(location=(0,0,0)); rig = bpy.context.object; rig.name = "Rig"
bpy.ops.object.mode_set(mode='EDIT')
eb = rig.data.edit_bones; low = eb[0]; low.name = "Lower"; low.head=(0,0,0); low.tail=(0,0,1)
up = eb.new("Upper"); up.head=(0,0,1); up.tail=(0,0,2); up.parent = low; up.use_connect = True
bpy.ops.object.mode_set(mode='OBJECT')
body.select_set(True); rig.select_set(True); bpy.context.view_layer.objects.active = rig
bpy.ops.object.parent_set(type='ARMATURE_AUTO')
bpy.ops.object.mode_set(mode='POSE')
pb = rig.pose.bones["Upper"]; pb.rotation_mode = 'XYZ'
for frame, angle in [(1, 0), (24, 90)]:
    pb.rotation_euler = (math.radians(angle), 0, 0); pb.keyframe_insert("rotation_euler", frame=frame)
rig.animation_data.action.name = "Bend"
bpy.ops.object.mode_set(mode='OBJECT')
bpy.context.scene.frame_start = 1; bpy.context.scene.frame_end = 24
bpy.ops.export_scene.fbx(filepath=out, use_selection=False, add_leaf_bones=False, bake_anim=True, bake_anim_use_all_actions=True, bake_anim_use_nla_strips=False)
print("WROTE", out)
