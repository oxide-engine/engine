"""Ground cover, shrubs, rocks and dead wood of the forest pack -> one glTF each,
with its pictures by the side.
python scatter.py <pack folder> <out folder> [name ...]"""
import sys, os, numpy as np, collections
from PIL import Image
import gltfin, meshutil as mu, forest as F

def blade(co, uv, tris, rings=2):
    """A leaf or blade of grass as a strip: `rings` pairs of its own vertices (left
    and right edge) and its tip. The width and the bend stay, the hundred
    triangles of the source do not. Returns (co, uv, tris) or None."""
    v = np.unique(tris); p = co[v]; q = p - p.mean(0)
    _, s, vt = np.linalg.svd(q, full_matrices=False)
    along = q @ vt[0]
    # The foot is the end nearer to the ground.
    if p[np.argmin(along), 2] > p[np.argmax(along), 2]: along = -along
    lo, hi = along.min(), along.max(); length = hi - lo
    if length < 1e-5 or len(v) < 4: return None
    side = q @ vt[1]; out_i = []
    for k in range(rings):
        t = lo + length * (0.04 + 0.62 * k / max(rings - 1, 1)) if rings > 1 else lo + length * 0.04
        near = np.abs(along - t) < length * 0.14
        if near.sum() < 2: near = np.argsort(np.abs(along - t))[:4]
        idx = np.flatnonzero(near) if near.dtype == bool else near
        out_i += [idx[np.argmin(side[idx])], idx[np.argmax(side[idx])]]
    out_i.append(int(np.argmax(along)))
    vi = v[np.array(out_i)]; t = []
    if np.linalg.norm(co[vi[0]] - co[vi[1]]) < 0.02 * length: return None  # no width: a stalk seen edge on
    for k in range(rings - 1):
        a0, b0, a1, b1 = 2 * k, 2 * k + 1, 2 * k + 2, 2 * k + 3
        t += [[a0, b0, b1], [a0, b1, a1]]
    last = 2 * (rings - 1); t.append([last, last + 1, 2 * rings])
    return co[vi], uv[vi], np.array(t)

def compose_tile(parts, cfg, rng):
    """A square metre of meadow from the tufts of a patch: every tuft type once,
    its blades reduced to strips, then many copies at random places, sizes and turns."""
    kinds = {}
    for p in parts:
        k = p["name"].rsplit("_", 1)[0]
        if k in kinds or k not in cfg["tile"]: continue
        co, uv, tr = p["co"], p["uv"], p["tris"]
        low = co[:, 2] <= np.percentile(co[:, 2], 8)
        origin = np.array([co[low, 0].mean(), co[low, 1].mean(), co[:, 2].min()])
        comp, n = mu.islands(len(co), tr, co, weld=1e-6); order = np.argsort(comp, kind="stable"); st = np.concatenate([[0], np.cumsum(np.bincount(comp, minlength=n))])
        pieces = []
        for c in range(n):
            b = blade(co - origin, uv, tr[order[st[c]:st[c + 1]]], rings=cfg["tile"][k].get("rings", 2))
            if b is not None: pieces.append(b)
        kinds[k] = pieces
    out = []; size = cfg.get("tile_size", 1.0)
    for k, spec in cfg["tile"].items():
        for _ in range(spec["count"]):
            sc = rng.uniform(*spec["scale"]); tall = sc * rng.uniform(*spec.get("tall", (1.0, 1.0)))
            a = rng.uniform(0, 2 * np.pi); c, s_ = np.cos(a), np.sin(a)
            m = np.array([[c * sc, -s_ * sc, 0], [s_ * sc, c * sc, 0], [0, 0, tall]])
            at = np.array([rng.uniform(-size / 2, size / 2), rng.uniform(-size / 2, size / 2), 0.0])
            keep = spec.get("keep", 1.0)
            # Every tuft has its own tone: fresh, olive, or dry and straw-coloured.
            tones = spec.get("tones", cfg.get("tones", [((1, 1, 1), 1.0)]))
            w = np.array([t[1] for t in tones], float); tone = np.array(tones[rng.choice(len(tones), p=w / w.sum())][0], np.float32)
            tone = np.clip(tone * (1 + (rng.random(3) - 0.5) * 0.12), 0, 1)
            for co, uv, tr in kinds[k]:
                if keep < 1.0 and rng.random() > keep: continue
                out.append(dict(name=k, co=(co @ m.T + at).astype(np.float32), n=None, uv=uv, tris=tr, material=parts[0]["material"], tint=tone))
    return out

def round_pieces(co, tris, comp, count):
    """Two flags per vertex: it is on a round piece (a stem: the sides of a tube face every
    way and cancel out, those of a leaf add up), and that piece is wound inside out."""
    p = co[tris].astype(np.float64); area = np.cross(p[:, 1] - p[:, 0], p[:, 2] - p[:, 0]); size = np.linalg.norm(area, axis=1)
    total = np.bincount(comp, size, count) + 1e-15; per_piece = lambda v: np.stack([np.bincount(comp, v[:, i], count) for i in range(3)], 1)
    centre = per_piece(p.mean(1) * size[:, None]) / total[:, None]
    round_ = np.linalg.norm(per_piece(area), axis=1) / total < 0.35
    inside_out = round_ & (np.bincount(comp, np.sum(area * (p.mean(1) - centre[comp]), axis=1), count) < 0)
    stem, turned = np.zeros(len(co), bool), np.zeros(len(co), bool)
    stem[tris.ravel()] = np.repeat(round_[comp], 3); turned[tris.ravel()] = np.repeat(inside_out[comp], 3)
    return stem, turned

def convert(pack, out, cfg):
    name = cfg["name"]; path = os.path.join(pack, "scatter", cfg["src"]); folder = os.path.dirname(path)
    parts, g = gltfin.load(path); rng = np.random.default_rng(cfg.get("seed", 3))
    # The pictures of one plant of the pack are upside down for its file: its triangles fall
    # between the leaves of the picture instead of on them.
    if cfg.get("flip_v"):
        for p in parts: p["uv"] = np.column_stack([p["uv"][:, 0], 1 - p["uv"][:, 1]])
    if "filter" in cfg: parts = [p for p in parts if cfg["filter"](p["name"])]
    if "tile" in cfg: parts = compose_tile(parts, cfg, rng)
    by_mat = collections.defaultdict(list)
    for p in parts: by_mat[p["material"]].append((p["co"], p["uv"], p["tris"]))
    tints = {m: np.vstack([np.tile(np.asarray(p.get("tint", (1, 1, 1)), np.float32), (len(p["co"]), 1)) for p in parts if p["material"] == m]) for m in by_mat}
    glb = F.Glb(out); stats = {}; built = []
    lo = np.min([p["co"].min(0) for p in parts], axis=0); hi = np.max([p["co"].max(0) for p in parts], axis=0)
    centre = np.array([(lo[0] + hi[0]) / 2, (lo[1] + hi[1]) / 2, lo[2] + cfg.get("sink", 0.0)]); scale = cfg.get("scale", 1.0)
    if "height" in cfg: scale = cfg["height"] / (hi[2] - lo[2])
    for mat, plist in by_mat.items():
        co, uv, tr = [], [], []; off = 0
        for c, u, t in plist: co.append(c); uv.append(u); tr.append(t + off); off += len(c)
        co = (np.vstack(co) - centre) * scale; uv = np.vstack(uv); tr = np.vstack(tr)
        m = g["materials"][mat]; pbr = m["pbrMetallicRoughness"]
        uri = lambda t: g["images"][g["textures"][t["index"]]["source"]]["uri"] if t else None
        alb_file = uri(pbr.get("baseColorTexture")); nrm_file = uri(m.get("normalTexture")); orm_file = uri(pbr.get("metallicRoughnessTexture"))
        # Triangles that the texture's alpha cuts away are not drawn: the models are
        # real geometry, the mask only trims a few leftovers.
        im = Image.open(os.path.join(folder, alb_file))
        if im.mode == "RGBA" and m.get("alphaMode") == "MASK":
            a = np.asarray(im)[..., 3]; c = uv[tr].mean(1) % 1.0
            keep = a[np.clip(((1 - c[:, 1]) * im.size[1]).astype(int), 0, im.size[1] - 1), np.clip((c[:, 0] * im.size[0]).astype(int), 0, im.size[0] - 1)] >= 100
            tr = tr[keep]
        foliage = cfg.get("foliage", True)
        if cfg.get("ratio", 1.0) < 1.0:
            if foliage:
                comp, n = mu.islands(len(co), tr, co, weld=1e-6); count = np.bincount(comp, minlength=n)
                order = np.argsort(comp, kind="stable"); starts = np.concatenate([[0], np.cumsum(count)])
                jobs, kept = [], []
                for c in range(n):
                    t = tr[order[starts[c]:starts[c + 1]]]; v, inv = np.unique(t, return_inverse=True)
                    target = max(cfg.get("min_tris", 6), int(round(len(t) * cfg["ratio"])))
                    if len(t) <= target: kept.append((co[v], uv[v], inv.reshape(-1, 3)))
                    else: jobs.append((co[v], uv[v], inv.reshape(-1, 3), target / len(t)))
                print(name, "decimating", len(jobs), "pieces"); sys.stdout.flush()
                kept += [F.unweld(*r) for r in F.decimate(jobs, weld=1e-6) if len(r[1])]
                co, uv, tr = [], [], []; off = 0
                for c, u, t in kept: co.append(c); uv.append(u); tr.append(t + off); off += len(c)
                co = np.vstack(co).astype(np.float32); uv = np.vstack(uv).astype(np.float32); tr = np.vstack(tr)
            else:
                co, uv, tr = F.unweld(*F.decimate([(co, uv, tr, cfg["ratio"])])[0])
        built.append((mat, co, uv, tr, alb_file, nrm_file, orm_file, m))
    occ_p = np.vstack([b[1][b[3]].mean(1) for b in built]); occ_a = np.concatenate([mu.tri_area(b[1], b[3]) for b in built])
    top = max(b[1][:, 2].max() for b in built)
    for mat, co, uv, tr, alb_file, nrm_file, orm_file, m in built:
        n = F.smooth_normals(co, tr, weld=1e-6)
        foliage = cfg.get("foliage", True)
        shade = np.ones(len(co), np.float32)
        if foliage:
            vis = F.sky_visibility(co + n * 0.005, occ_p, occ_a, voxel=cfg.get("voxel", 0.03), extinction=cfg.get("extinction", 0.5))
            # The foot of a plant stands among its neighbours: darker than its own
            # leaves alone would make it.
            foot = np.clip(co[:, 2] / (top * cfg.get("foot_height", 0.5)), 0, 1)
            ao = np.clip((cfg.get("ao_floor", 0.15) + (1 - cfg.get("ao_floor", 0.15)) * vis) * (cfg.get("foot", 0.45) + (1 - cfg.get("foot", 0.45)) * foot), 0, 1)
            # One shade per leaf, and a little darker towards the ground.
            comp, k = mu.islands(len(co), tr, co, weld=1e-6); per = 1 + (rng.random(k) - 0.5) * 2 * cfg.get("variation", 0.12)
            vshade = np.ones(len(co)); vshade[tr.ravel()] = np.repeat(per[comp], 3)
            shade = (vshade * (0.8 + 0.2 * foot)).astype(np.float32)
            # Leaves show both faces: the normal follows the face that looks up, so a
            # meadow takes the light of the sky and not of the ground. A stem is round
            # and keeps its own, outwards.
            stem, turned = round_pieces(co, tr, comp, k); n = np.where(turned[:, None], -n, n)
            n = np.where((~stem & (n[:, 2] < 0))[:, None], -n, n)
            up = np.array([0, 0, 1.0]); n = n + up * np.where(stem, 0.0, cfg.get("up_normals", 0.35))[:, None]; n = (n / np.linalg.norm(n, axis=1, keepdims=True)).astype(np.float32)
            # ...and the triangle agrees with it, or the renderer would turn it back.
            fn = np.cross(co[tr[:, 1]] - co[tr[:, 0]], co[tr[:, 2]] - co[tr[:, 0]]); wrong = np.sum(fn * n[tr].mean(1), axis=1) < 0
            tr = tr.copy(); tr[wrong] = tr[wrong][:, ::-1]
        else: ao = np.ones(len(co), np.float32)
        tint = tints[mat] if len(tints[mat]) == len(co) else np.ones((len(co), 3), np.float32)
        color = np.column_stack([tint * shade[:, None], ao]).astype(np.float32)
        size = cfg.get("tex", 4096); key = cfg.get("textures", name) + (f"_{mat}" if len({b[4] for b in built}) > 1 else "")
        def picture(file, kind, **change): 
            def make(): im = F.tex(os.path.join(folder, file), size, **change); return F.matt(im, cfg["matt"]) if kind == "orm" and "matt" in cfg else im
            return glb.file(f"textures/{key}_{kind}.jpg", make) if file else None
        alb = picture(alb_file, "albedo", gain=cfg.get("gain", 1.0), saturation=cfg.get("saturation", 1.0), tint=cfg.get("tint"))
        nrm = picture(nrm_file, "normal")
        orm = picture(orm_file, "orm", zero_blue=True)
        mi = glb.material(name, alb, nrm, orm, roughness=cfg.get("roughness", 1.0), double_sided=foliage, occlusion=not foliage)
        glb.primitive(co, n, uv, tr, mi, color); stats[mat] = len(tr)
    size = glb.save(os.path.join(out, name + ".gltf"), name)
    print(name, stats, f"{size/1e6:.1f} MB", "height", round(float(top), 2)); sys.stdout.flush()

CONFIGS = {
    "grass": dict(name="grass", src="WildGrass/SM_WildGrass_Patch01_01.gltf", ratio=0.045, min_tris=4, roughness=0.55, gain=1.1, saturation=1.1, scale=1.0, voxel=0.03, extinction=0.3, foot=0.55, variation=0.08),
    # The texture gives the veins and the shading of a blade, almost without colour
    # (saturation 0.25, about 0.59 sRGB = 0.31 linear); the tone of each tuft gives
    # the colour, in linear values so that the albedo comes out real: fresh green
    # (0.06, 0.11, 0.025), olive, straw (0.26, 0.21, 0.07), dry.
    "lawn": dict(name="grass", textures="grass", src="WildGrass/SM_WildGrass_Patch01_01.gltf", roughness=0.7, gain=1.9, saturation=0.25, voxel=0.03, extinction=0.22, foot=0.5, foot_height=0.6, variation=0.12, up_normals=0.45,
                 tones=[((0.19, 0.35, 0.08), 4.5), ((0.29, 0.33, 0.09), 2.5), ((0.85, 0.69, 0.24), 2.0), ((0.48, 0.35, 0.15), 1.0)],
                 tile=dict(Tuft_A05=dict(count=240, rings=4, scale=(1.6, 2.6), tall=(1.0, 1.8)),
                           Tuft_E05=dict(count=5, rings=4, scale=(1.0, 1.4), tall=(1.4, 2.0), keep=0.5, tones=[((1.0, 0.95, 0.7), 1), ((1.0, 0.8, 0.25), 1)]))),
    "lawn_tall": dict(name="grass_b", textures="grass", src="WildGrass/SM_WildGrass_Patch03_01.gltf", roughness=0.72, gain=1.9, saturation=0.25, voxel=0.03, extinction=0.2, foot=0.5, foot_height=0.6, variation=0.14, up_normals=0.4, seed=5,
                 tones=[((0.85, 0.69, 0.24), 5), ((0.48, 0.35, 0.15), 2.5), ((0.29, 0.33, 0.09), 2.5)],
                 tile=dict(Tuft_A05=dict(count=160, rings=4, scale=(2.2, 3.4), tall=(1.4, 2.6)),
                           Tuft_E05=dict(count=10, rings=4, scale=(1.0, 1.5), tall=(1.8, 2.8), keep=0.6, tones=[((1.0, 0.95, 0.7), 2), ((1.0, 0.8, 0.25), 1)]))),
    "grass_b": dict(name="grass_b", src="WildGrass/SM_WildGrass_Patch03_01.gltf", ratio=0.045, min_tris=4, roughness=0.55, gain=1.1, saturation=1.1, scale=1.0, voxel=0.03, extinction=0.3, foot=0.55, variation=0.08, seed=5),
    "fern": dict(name="fern", src="Fern_B/SM_Fern_BPatch01_1.gltf", ratio=0.6, min_tris=24, matt=0.55, gain=1.15, voxel=0.04, extinction=0.4, up_normals=0.25),
    "nettles": dict(name="nettles", src="Nettles_A/SM_Nettles_APatch01_1.gltf", ratio=0.25, min_tris=10, matt=0.55, gain=1.15, voxel=0.05, extinction=0.4, up_normals=0.2),
    "shrub": dict(name="shrub", src="Tree_A_Sprout/SM_Tree_A_SproutPatch01_1.gltf", flip_v=True, matt=0.7, gain=1.1, voxel=0.05, extinction=0.4, up_normals=0.2, scale=1.5),
    "moss_rock_a": dict(name="moss_rock_a", textures="moss_rock", src="rock_moss_set_01/sm_rock_moss_set_01_a.gltf", foliage=False, sink=0.5, gain=1.0, saturation=0.75, tint=(1.0, 1.02, 1.0)),
    "moss_rock_b": dict(name="moss_rock_b", textures="moss_rock", src="rock_moss_set_01/sm_rock_moss_set_01_d.gltf", foliage=False, sink=0.3, gain=1.0, saturation=0.75, tint=(1.0, 1.02, 1.0)),
    "cliff_boulder": dict(name="cliff_boulder", src="cliff_boulders/cliff_boulder_b.gltf", foliage=False, ratio=0.3, sink=0.3),
    "fallen_log": dict(name="fallen_log", src="dead_tree_trunk_02/sm_dead_tree_trunk_02.gltf", foliage=False, ratio=0.3, sink=0.1),
    "fallen_branch": dict(name="fallen_branch", src="Dead_Branch_A/SM_Dead_Branch_A7_01.gltf", foliage=False, sink=0.0),
}
if __name__ == "__main__":
    pack, out = sys.argv[1:3]
    for n in sys.argv[3:] or CONFIGS: convert(pack, out, CONFIGS[n])
