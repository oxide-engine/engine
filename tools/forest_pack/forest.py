"""Shared pieces of the plant converters: mesh helpers, crown occlusion, GLB writer."""
import numpy as np, struct, json, io, os, subprocess, tempfile
from PIL import Image
import meshutil as mu
BLENDER = r"C:/Program Files/Blender Foundation/Blender 5.1/blender.exe"
HERE = os.path.dirname(os.path.abspath(__file__))

def decimate(meshes, weld=1e-5):
    """meshes: list of (co, uv, tris, ratio). Returns list of (co, tris, corner_uv)."""
    if not meshes: return []
    import hashlib
    h = hashlib.sha1(repr(weld).encode())
    for co, uv, tris, ratio in meshes: h.update(np.ascontiguousarray(co, np.float32).tobytes()); h.update(np.ascontiguousarray(tris, np.int64).tobytes()); h.update(repr(round(float(ratio), 6)).encode())
    cache = os.path.join(HERE, "cache", h.hexdigest() + ".npz"); os.makedirs(os.path.dirname(cache), exist_ok=True)
    if os.path.exists(cache):
        with np.load(cache) as o: return [(o[f"co_{i}"], o[f"tris_{i}"], o[f"cuv_{i}"]) for i in range(len(meshes))]
    d = {"count": len(meshes), "weld": weld}
    for i, (co, uv, tris, ratio) in enumerate(meshes):
        d[f"co_{i}"] = co; d[f"uv_{i}"] = uv; d[f"tris_{i}"] = tris; d[f"ratio_{i}"] = ratio
    tmp = tempfile.mkdtemp(prefix="forest_"); a, b = os.path.join(tmp, "in.npz"), os.path.join(tmp, "out.npz")
    np.savez(a, **d)
    r = subprocess.run([BLENDER, "-b", "--factory-startup", "-P", os.path.join(HERE, "blender_decimate.py"), "--", a, b], capture_output=True, text=True)
    if not os.path.exists(b): raise RuntimeError(r.stdout[-2000:] + r.stderr[-2000:])
    with np.load(b) as o: res = [(o[f"co_{i}"], o[f"tris_{i}"], o[f"cuv_{i}"]) for i in range(len(meshes))]
    import shutil; shutil.copyfile(b, cache)
    try: os.remove(a); os.remove(b); os.rmdir(tmp)
    except OSError: pass
    return res

def unweld(co, tris, cuv):
    """One vertex per (position, uv): returns co, uv, tris."""
    key = np.column_stack([tris.ravel(), np.round(cuv.reshape(-1, 2) * 8192).astype(np.int64)])
    u, inv = np.unique(key, axis=0, return_inverse=True)
    return co[u[:, 0]], cuv.reshape(-1, 2)[np.unique(inv, return_index=True)[1]], inv.reshape(-1, 3)

def smooth_normals(co, tris, weld=1e-5):
    """Area-weighted normals shared by vertices at the same place."""
    q = np.round(co / weld).astype(np.int64); _, idx = np.unique(q, axis=0, return_inverse=True); idx = idx.ravel()
    fn = np.cross(co[tris[:, 1]] - co[tris[:, 0]], co[tris[:, 2]] - co[tris[:, 0]])
    acc = np.zeros((idx.max() + 1, 3))
    for k in range(3): np.add.at(acc, idx[tris[:, k]], fn)
    n = acc[idx]; l = np.linalg.norm(n, axis=1, keepdims=True)
    return (n / np.maximum(l, 1e-20)).astype(np.float32)

def axis_angle(axis, deg):
    a = np.asarray(axis, np.float64); l = np.linalg.norm(a)
    if l < 1e-9 or abs(deg) < 1e-9: return np.eye(3)
    a = a / l; t = np.radians(deg); c, s = np.cos(t), np.sin(t); x, y, z = a
    return np.array([[c + x * x * (1 - c), x * y * (1 - c) - z * s, x * z * (1 - c) + y * s],
                     [y * x * (1 - c) + z * s, c + y * y * (1 - c), y * z * (1 - c) - x * s],
                     [z * x * (1 - c) - y * s, z * y * (1 - c) + x * s, c + z * z * (1 - c)]])

def sky_visibility(points, occ_points, occ_area, voxel=0.2, extinction=0.5, dirs=32):
    """How much of the sky each point sees through the plant's own foliage: the leaf
    area is poured into a grid, every cell looks through it along `dirs` directions
    of the upper hemisphere (cosine weighted, Beer-Lambert), and the points read the
    cells around them. 1 = open sky."""
    lo = occ_points.min(0) - voxel * 2; hi = occ_points.max(0) + voxel * 2
    lo = np.minimum(lo, points.min(0) - voxel); hi = np.maximum(hi, points.max(0) + voxel)
    shape = np.ceil((hi - lo) / voxel).astype(int) + 2
    grid = np.zeros(shape, np.float32)
    ij = np.clip(((occ_points - lo) / voxel).astype(int), 0, shape - 1)
    np.add.at(grid, (ij[:, 0], ij[:, 1], ij[:, 2]), occ_area)
    grid *= extinction / voxel ** 2
    cells = np.stack(np.meshgrid(*[np.arange(n) for n in shape], indexing="ij"), -1).reshape(-1, 3).astype(np.float32) + 0.5
    vis = np.zeros(len(cells), np.float64); rng = np.random.default_rng(7)
    steps = int(np.linalg.norm(shape)) + 2
    for k in range(dirs):
        u1 = (k + 0.5) / dirs; r = np.sqrt(u1); phi = 2 * np.pi * (rng.random() + k * 0.618)
        d = np.array([r * np.cos(phi), r * np.sin(phi), np.sqrt(1 - u1)], np.float32)
        tau = np.zeros(len(cells), np.float32); p = cells + d * 0.5; alive = np.arange(len(cells))
        for s in range(steps):
            q = p[alive].astype(np.int32); inside = np.all((q >= 0) & (q < shape), axis=1)
            alive = alive[inside]
            if not len(alive): break
            q = q[inside]; tau[alive] += grid[q[:, 0], q[:, 1], q[:, 2]]; p[alive] += d
        vis += np.exp(-tau)
    field = (vis / dirs).astype(np.float32).reshape(shape)
    # Trilinear read.
    g = (points - lo) / voxel - 0.5; g0 = np.clip(np.floor(g).astype(int), 0, shape - 2); f = np.clip(g - g0, 0, 1).astype(np.float32)
    out = np.zeros(len(points), np.float32)
    for dx in (0, 1):
        for dy in (0, 1):
            for dz in (0, 1):
                w = (f[:, 0] if dx else 1 - f[:, 0]) * (f[:, 1] if dy else 1 - f[:, 1]) * (f[:, 2] if dz else 1 - f[:, 2])
                out += w * field[g0[:, 0] + dx, g0[:, 1] + dy, g0[:, 2] + dz]
    return out

class Glb:
    """A minimal GLB writer: primitives with POSITION, NORMAL, TEXCOORD_0, COLOR_0, a
    metallic-roughness material each. Z up in, glTF's Y up out."""
    def __init__(self): self.bin = bytearray(); self.views = []; self.acc = []; self.prims = []; self.mats = []; self.images = []; self.textures = []; self._img = {}
    def _view(self, data, target=None):
        while len(self.bin) % 4: self.bin.append(0)
        self.views.append({"buffer": 0, "byteOffset": len(self.bin), "byteLength": len(data), **({"target": target} if target else {})})
        self.bin += data; return len(self.views) - 1
    def _acc(self, arr, ctype, typ, normalized=False, target=34962, minmax=False):
        a = {"bufferView": self._view(arr.tobytes(), target), "componentType": ctype, "count": len(arr), "type": typ}
        if normalized: a["normalized"] = True
        if minmax: a["min"] = arr.min(0).tolist(); a["max"] = arr.max(0).tolist()
        self.acc.append(a); return len(self.acc) - 1
    def image(self, key, pil, quality=90):
        if key in self._img: return self._img[key]
        # PNG: the engine reads the embedded pictures of a model with Bevy's glTF
        # loader, built without JPEG.
        b = io.BytesIO(); pil.convert("RGB").save(b, "PNG", compress_level=7)
        self.images.append({"bufferView": self._view(b.getvalue()), "mimeType": "image/png"}); self.textures.append({"source": len(self.images) - 1, "sampler": 0})
        self._img[key] = len(self.textures) - 1; return self._img[key]
    def material(self, name, albedo=None, normal=None, orm=None, roughness=1.0, double_sided=False, color=(1, 1, 1, 1), occlusion=False):
        pbr = {"baseColorFactor": list(color), "metallicFactor": 0.0, "roughnessFactor": roughness}
        if albedo is not None: pbr["baseColorTexture"] = {"index": albedo}
        if orm is not None: pbr["metallicRoughnessTexture"] = {"index": orm}
        m = {"name": name, "pbrMetallicRoughness": pbr, "doubleSided": double_sided}
        if normal is not None: m["normalTexture"] = {"index": normal}
        if orm is not None and occlusion: m["occlusionTexture"] = {"index": orm}
        self.mats.append(m); return len(self.mats) - 1
    def primitive(self, co, normals, uv, tris, material, color=None):
        y_up = lambda v: np.column_stack([v[:, 0], v[:, 2], -v[:, 1]]).astype(np.float32)
        attrs = {"POSITION": self._acc(y_up(co), 5126, "VEC3", minmax=True), "NORMAL": self._acc(y_up(normals), 5126, "VEC3"),
                 "TEXCOORD_0": self._acc(np.column_stack([uv[:, 0], 1.0 - uv[:, 1]]).astype(np.float32), 5126, "VEC2")}
        if color is not None: attrs["COLOR_0"] = self._acc(np.clip(np.round(color * 255), 0, 255).astype(np.uint8), 5121, "VEC4", normalized=True)
        self.prims.append({"attributes": attrs, "indices": self._acc(tris.astype(np.uint32).ravel(), 5125, "SCALAR", target=34963), "material": material})
    def save(self, path, name):
        doc = {"asset": {"version": "2.0", "generator": "OxideEngine forest tools"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"name": name, "mesh": 0}],
               "meshes": [{"name": name, "primitives": self.prims}], "materials": self.mats, "accessors": self.acc, "bufferViews": self.views,
               "buffers": [{"byteLength": len(self.bin)}], "samplers": [{"magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497}]}
        if self.images: doc["images"] = self.images; doc["textures"] = self.textures
        j = json.dumps(doc, separators=(",", ":")).encode(); j += b" " * (-len(j) % 4)
        while len(self.bin) % 4: self.bin.append(0)
        with open(path, "wb") as f:
            f.write(struct.pack("<III", 0x46546C67, 2, 12 + 8 + len(j) + 8 + len(self.bin)))
            f.write(struct.pack("<II", len(j), 0x4E4F534A)); f.write(j); f.write(struct.pack("<II", len(self.bin), 0x004E4942)); f.write(self.bin)
        return os.path.getsize(path)

def tex(path, size, gain=1.0, saturation=1.0, zero_blue=False, gamma=1.0, tint=None):
    im = Image.open(path).convert("RGB")
    if max(im.size) > size: im = im.resize((size, size), Image.LANCZOS)
    if gain != 1.0 or gamma != 1.0 or saturation != 1.0 or zero_blue or tint is not None:
        a = np.asarray(im).astype(np.float32) / 255
        if gamma != 1.0: a = a ** gamma
        if saturation != 1.0: l = a @ np.array([0.2126, 0.7152, 0.0722], np.float32); a = l[..., None] + (a - l[..., None]) * saturation
        a = a * gain
        if tint is not None: a = a * np.asarray(tint, np.float32)
        if zero_blue: a[..., 2] = 0
        im = Image.fromarray((np.clip(a, 0, 1) * 255 + 0.5).astype(np.uint8))
    return im
