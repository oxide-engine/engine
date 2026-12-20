"""Run inside Blender (blender -b -P blender_decimate.py -- in.npz out.npz).
Simplifies every mesh of `in.npz` (co_i, uv_i, tris_i, ratio_i) by collapsing edges and
writes it back with one vertex per triangle corner (co_i, uv_i)."""
import sys, numpy as np, bpy
src, dst = sys.argv[sys.argv.index("--") + 1:][:2]
data = np.load(src); out = {}
n = int(data["count"])
for i in range(n):
    co, uv, tris, ratio = data[f"co_{i}"], data[f"uv_{i}"], data[f"tris_{i}"], float(data[f"ratio_{i}"])
    mesh = bpy.data.meshes.new("m")
    mesh.vertices.add(len(co)); mesh.vertices.foreach_set("co", co.astype(np.float32).ravel())
    mesh.loops.add(len(tris) * 3); mesh.loops.foreach_set("vertex_index", tris.astype(np.int32).ravel())
    mesh.polygons.add(len(tris))
    mesh.polygons.foreach_set("loop_start", np.arange(0, len(tris) * 3, 3, dtype=np.int32))
    mesh.polygons.foreach_set("loop_total", np.full(len(tris), 3, dtype=np.int32))
    layer = mesh.uv_layers.new(name="UVMap"); layer.data.foreach_set("uv", uv[tris.ravel()].astype(np.float32).ravel())
    mesh.validate(clean_customdata=False); mesh.update()
    obj = bpy.data.objects.new("o", mesh); bpy.context.collection.objects.link(obj)
    if ratio < 0.995:
        bpy.context.view_layer.objects.active = obj; obj.select_set(True)
        # Vertices at the same place are one vertex: the collapse then keeps tubes closed.
        bpy.ops.object.mode_set(mode="EDIT"); bpy.ops.mesh.select_all(action="SELECT")
        bpy.ops.mesh.remove_doubles(threshold=float(data["weld"]) if "weld" in data else 1e-5); bpy.ops.object.mode_set(mode="OBJECT")
        mod = obj.modifiers.new(name="d", type="DECIMATE"); mod.decimate_type = "COLLAPSE"; mod.ratio = max(ratio, 0.001)
        mod.use_collapse_triangulate = True
        bpy.ops.object.modifier_apply(modifier=mod.name); obj.select_set(False)
    m = obj.data; m.calc_loop_triangles()
    nt = len(m.loop_triangles)
    vco = np.empty(len(m.vertices) * 3, np.float32); m.vertices.foreach_get("co", vco); vco = vco.reshape(-1, 3)
    tv = np.empty(nt * 3, np.int32); tl = np.empty(nt * 3, np.int32)
    m.loop_triangles.foreach_get("vertices", tv); m.loop_triangles.foreach_get("loops", tl)
    luv = np.empty(len(m.loops) * 2, np.float32); m.uv_layers[0].data.foreach_get("uv", luv); luv = luv.reshape(-1, 2)
    out[f"co_{i}"] = vco; out[f"tris_{i}"] = tv.reshape(-1, 3); out[f"cuv_{i}"] = luv[tl].reshape(-1, 3, 2)
    bpy.data.objects.remove(obj, do_unlink=True); bpy.data.meshes.remove(m)
np.savez(dst, **out)
print("decimated", n)
