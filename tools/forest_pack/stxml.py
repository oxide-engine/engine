"""Reader for the tree description files of the forest pack (XML: materials, twig
meshes, trunk objects, leaf references). Returns plain numpy arrays."""
import numpy as np, xml.etree.ElementTree as ET, os, pickle
def _f(el): return np.fromstring(el.text.replace(",", "."), sep=" ", dtype=np.float32) if el is not None and el.text else np.empty(0, np.float32)
def _i(el): return np.fromstring(el.text, sep=" ", dtype=np.int64) if el is not None and el.text else np.empty(0, np.int64)
def load(path):
    cache = path + ".pkl"
    if os.path.exists(cache): return pickle.load(open(cache, "rb"))
    root = ET.parse(path).getroot()
    out = {"materials": {}, "meshes": {}, "branches": [], "leaves": [], "bones": None}
    for m in root.findall("./Materials/Material"):
        out["materials"][int(m.attrib["ID"])] = dict(m.attrib, maps={mp.attrib.get("Name"): mp.attrib.get("File") for mp in m.findall("Map")})
    for m in root.findall("./Meshes/Mesh"):
        lod = m.find("LOD"); v = lod.find("Vertices")
        d = {k: _f(v.find(k)) for k in ("X", "Y", "Z", "NormalX", "NormalY", "NormalZ", "TexcoordU", "TexcoordV")}
        out["meshes"][int(m.attrib["ID"])] = dict(co=np.column_stack([d["X"], d["Y"], d["Z"]]),
            n=np.column_stack([d["NormalX"], d["NormalY"], d["NormalZ"]]) if len(d["NormalX"]) else None,
            uv=np.column_stack([d["TexcoordU"], d["TexcoordV"]]), tris=_i(lod.find("TriangleIndices")).reshape(-1, 3),
            attrib=dict(m.attrib), children=[c.tag for c in v])
    for o in root.findall("./Objects/Object"):
        pts, t, lr = o.find("Points"), o.find("Triangles"), o.find("LeafReferences")
        if pts is not None and t is not None:
            v = o.find("Vertices")
            out["branches"].append(dict(mat=int(t.attrib["Material"]), pts=np.column_stack([_f(pts.find(k)) for k in "XYZ"]),
                u=_f(v.find("TexcoordU")), v=_f(v.find("TexcoordV")),
                nrm=np.column_stack([_f(v.find(k)) for k in ("NormalX", "NormalY", "NormalZ")]) if v.find("NormalX") is not None else None,
                pi=_i(t.find("PointIndices")).reshape(-1, 3), vi=_i(t.find("VertexIndices")).reshape(-1, 3),
                attrib=dict(o.attrib), vchildren=[c.tag for c in v], pchildren=[c.tag for c in pts]))
        elif lr is not None:
            out["leaves"].append(dict(mat=int(lr.attrib["Material"]), pos=np.column_stack([_f(lr.find(k)) for k in "XYZ"]),
                scale=_f(lr.find("Scale")), axis=np.column_stack([_f(lr.find(k)) for k in ("RotAxisX", "RotAxisY", "RotAxisZ")]),
                angle=_f(lr.find("RotAngle")), mesh=_f(lr.find("MeshID")).astype(np.int64), attrib=dict(o.attrib), children=[c.tag for c in lr]))
    out["top"] = [(c.tag, dict(c.attrib)) for c in root]
    pickle.dump(out, open(cache, "wb"), protocol=4)
    return out
