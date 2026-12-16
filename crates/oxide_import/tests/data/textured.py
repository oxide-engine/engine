# Makes textured.fbx, the FBX with color, roughness, metallic and normal maps
# of the import tests (textures embedded):
# blender -b --factory-startup --python textured.py -- textured.fbx
import bpy, sys, os, tempfile
out = sys.argv[sys.argv.index("--")+1]
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.mesh.primitive_plane_add(size=1.0)
plane = bpy.context.object; plane.name = "Panel"
work = tempfile.mkdtemp()
def picture(name, color, data):
    image = bpy.data.images.new(name, 8, 8)
    image.pixels = list(color) * 64
    image.filepath_raw = os.path.join(work, name + ".png"); image.file_format = 'PNG'; image.save()
    if data:
        image.colorspace_settings.name = 'Non-Color'
    return image
mat = bpy.data.materials.new("Metal"); mat.use_nodes = True
nodes, links = mat.node_tree.nodes, mat.node_tree.links
bsdf = nodes["Principled BSDF"]
def texture(name, color, data):
    node = nodes.new("ShaderNodeTexImage"); node.image = picture(name, color, data); return node
links.new(texture("color", (0.2, 0.4, 0.8, 1), False).outputs["Color"], bsdf.inputs["Base Color"])
links.new(texture("rough", (0.25, 0.25, 0.25, 1), True).outputs["Color"], bsdf.inputs["Roughness"])
links.new(texture("metal", (1, 1, 1, 1), True).outputs["Color"], bsdf.inputs["Metallic"])
normal = nodes.new("ShaderNodeNormalMap")
links.new(texture("normal", (0.5, 0.5, 1, 1), True).outputs["Color"], normal.inputs["Color"])
links.new(normal.outputs["Normal"], bsdf.inputs["Normal"])
plane.data.materials.append(mat)
bpy.ops.export_scene.fbx(filepath=out, path_mode='COPY', embed_textures=True)
print("WROTE", out)
