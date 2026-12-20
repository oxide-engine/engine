"""Reads a .gltf + .bin of the pack's scatter folder: every node baked into Z up
world space (GPU instancing included). Returns a list of parts:
dict(name, co, n, uv, tris, material)."""
import json, os, numpy as np
CT = {5120: np.int8, 5121: np.uint8, 5122: np.int16, 5123: np.uint16, 5125: np.uint32, 5126: np.float32}
NC = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT4": 16}
def quat(q):
    x, y, z, w = q
    return np.array([[1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w)], [2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w)], [2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)]])
def trs(t=(0, 0, 0), r=(0, 0, 0, 1), s=(1, 1, 1)):
    m = np.eye(4); m[:3, :3] = quat(r) * np.asarray(s, np.float64); m[:3, 3] = t; return m
def load(path):
    g = json.load(open(path)); folder = os.path.dirname(path)
    bufs = [open(os.path.join(folder, b["uri"]), "rb").read() for b in g["buffers"]]
    def acc(i):
        a = g["accessors"][i]; v = g["bufferViews"][a["bufferView"]]; dt = CT[a["componentType"]]; n = NC[a["type"]]
        off = v.get("byteOffset", 0) + a.get("byteOffset", 0); stride = v.get("byteStride", 0)
        if stride and stride != np.dtype(dt).itemsize * n:
            raw = np.frombuffer(bufs[v["buffer"]], np.uint8, stride * (a["count"] - 1) + np.dtype(dt).itemsize * n, off)
            arr = np.lib.stride_tricks.as_strided(raw, (a["count"], np.dtype(dt).itemsize * n), (stride, 1)).copy().view(dt).reshape(a["count"], n)
        else: arr = np.frombuffer(bufs[v["buffer"]], dt, a["count"] * n, off).reshape(a["count"], n)
        if a.get("normalized"): arr = arr.astype(np.float32) / np.iinfo(dt).max
        return arr
    parts = []
    def walk(i, parent):
        nd = g["nodes"][i]
        m = parent @ (np.array(nd["matrix"]).reshape(4, 4).T if "matrix" in nd else trs(nd.get("translation", (0, 0, 0)), nd.get("rotation", (0, 0, 0, 1)), nd.get("scale", (1, 1, 1))))
        if "mesh" in nd:
            mats = [m]
            inst = nd.get("extensions", {}).get("EXT_mesh_gpu_instancing")
            if inst:
                at = inst["attributes"]; k = g["accessors"][next(iter(at.values()))]["count"]
                T = acc(at["TRANSLATION"]) if "TRANSLATION" in at else np.zeros((k, 3)); R = acc(at["ROTATION"]) if "ROTATION" in at else np.tile([0, 0, 0, 1.0], (k, 1)); S = acc(at["SCALE"]) if "SCALE" in at else np.ones((k, 3))
                mats = [m @ trs(T[j], R[j], S[j]) for j in range(k)]
            for prim in g["meshes"][nd["mesh"]]["primitives"]:
                a = prim["attributes"]; co = acc(a["POSITION"]).astype(np.float64)
                nr = acc(a["NORMAL"]).astype(np.float64) if "NORMAL" in a else None
                uv = acc(a["TEXCOORD_0"]).astype(np.float32) if "TEXCOORD_0" in a else np.zeros((len(co), 2), np.float32)
                tris = acc(prim["indices"]).astype(np.int64).reshape(-1, 3) if "indices" in prim else np.arange(len(co)).reshape(-1, 3)
                for mm in mats:
                    w = co @ mm[:3, :3].T + mm[:3, 3]; zup = np.column_stack([w[:, 0], -w[:, 2], w[:, 1]]).astype(np.float32)
                    nz = None
                    if nr is not None:
                        nw = nr @ np.linalg.inv(mm[:3, :3]); nw /= np.maximum(np.linalg.norm(nw, axis=1, keepdims=True), 1e-12); nz = np.column_stack([nw[:, 0], -nw[:, 2], nw[:, 1]]).astype(np.float32)
                    t = tris if np.linalg.det(mm[:3, :3]) > 0 else tris[:, ::-1]
                    parts.append(dict(name=nd.get("name", ""), co=zup, n=nz, uv=np.column_stack([uv[:, 0], 1 - uv[:, 1]]), tris=t, material=prim.get("material")))
        for c in nd.get("children", []): walk(c, m)
    for r in g["scenes"][g.get("scene", 0)]["nodes"]: walk(r, np.eye(4))
    return parts, g
