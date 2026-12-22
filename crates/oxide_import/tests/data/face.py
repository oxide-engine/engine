# Makes face.fbx, the FBX with blend shapes (one animated), a glowing and
# cut-out material, two levels of detail and a collision hull of the import tests:
# blender -b --factory-startup --python face.py -- face.fbx
import bpy, sys, os, tempfile
out = sys.argv[sys.argv.index("--")+1]
bpy.ops.wm.read_factory_settings(use_empty=True)
work = tempfile.mkdtemp()
def picture(name, pixel):
    image = bpy.data.images.new(name, 8, 8, alpha=True)
    image.pixels = [value for index in range(64) for value in pixel(index)]
    image.filepath_raw = os.path.join(work, name + ".png"); image.file_format = 'PNG'; image.save()
    return image
mat = bpy.data.materials.new("Skin"); mat.use_nodes = True
nodes, links = mat.node_tree.nodes, mat.node_tree.links
bsdf = nodes["Principled BSDF"]
def texture(name, pixel):
    node = nodes.new("ShaderNodeTexImage"); node.image = picture(name, pixel); return node
links.new(texture("glow", lambda index: (1, 0.5, 0, 1)).outputs["Color"], bsdf.inputs["Emission Color"])
bsdf.inputs["Emission Strength"].default_value = 2.0
# Half of the picture is a hole.
links.new(texture("holes", lambda index: (float(index % 8 < 4),) * 3 + (1,)).outputs["Color"], bsdf.inputs["Alpha"])

def head(name, cuts):
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=(0, 0, 0.5))
    object = bpy.context.object; object.name = name; object.data.name = name
    if cuts:
        bpy.ops.object.mode_set(mode='EDIT'); bpy.ops.mesh.subdivide(number_cuts=cuts); bpy.ops.object.mode_set(mode='OBJECT')
    object.data.materials.append(mat)
    return object
near = head("Head_LOD0", 2)
near.shape_key_add(name="Basis")
smile, blink = near.shape_key_add(name="Smile"), near.shape_key_add(name="Blink")
for index, vertex in enumerate(near.data.vertices):
    if vertex.co.z > 0.49:
        smile.data[index].co = vertex.co + __import__("mathutils").Vector((0, 0, 0.25))
    if vertex.co.x > 0.49:
        blink.data[index].co = vertex.co + __import__("mathutils").Vector((0.5, 0, 0))
smile.value = 0.25
for frame, value in [(1, 0.0), (24, 1.0)]:
    blink.value = value; blink.keyframe_insert("value", frame=frame)
near.data.shape_keys.animation_data.action.name = "Wink"
head("Head_LOD1", 0)
bpy.ops.mesh.primitive_cube_add(size=1.0, location=(0, 0, 0.5)); bpy.context.object.name = "UCX_Head_01"
bpy.context.scene.frame_start = 1; bpy.context.scene.frame_end = 24
bpy.ops.export_scene.fbx(filepath=out, path_mode='COPY', embed_textures=True, bake_anim=True,
    # The whole scene as one animation: Blender leaves the shape keys out of the one per action.
    bake_anim_use_all_actions=False, bake_anim_use_nla_strips=False)
print("WROTE", out)
