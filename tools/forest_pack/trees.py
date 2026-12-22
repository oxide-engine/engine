"""Trees of the forest pack -> one glTF each for the Landscape template, as
assemblies: a trunk, a few twigs, and the places where each twig goes
(`OXIDE_assembly`, crates/oxide_import/src/assembly.rs).
python trees.py <pack folder> <out folder> [name ...]"""
import sys, os, numpy as np, collections
from PIL import Image
import stxml, meshutil as mu, forest as F

def merge(parts):
    cos, uvs, trs, off = [], [], [], 0
    for co, uv, tr in parts:
        cos.append(co); uvs.append(uv); trs.append(tr + off); off += len(co)
    return np.vstack(cos).astype(np.float32), np.vstack(uvs).astype(np.float32), np.vstack(trs)

def branch_mesh(b):
    """A trunk object: positions per point, UVs per vertex -> one vertex per pair."""
    area = np.linalg.norm(np.cross(b["pts"][b["pi"][:, 1]] - b["pts"][b["pi"][:, 0]], b["pts"][b["pi"][:, 2]] - b["pts"][b["pi"][:, 0]]), axis=1)
    pi, vi = b["pi"][area > 1e-10], b["vi"][area > 1e-10]
    key = pi.ravel() * (len(b["u"]) + 1) + vi.ravel(); u, first, inv = np.unique(key, return_index=True, return_inverse=True)
    return b["pts"][pi.ravel()[first]], np.column_stack([b["u"], b["v"]])[vi.ravel()[first]], inv.reshape(-1, 3)

def needles(m, cfg, rng):
    """A twig of needles: every needle becomes one tapered triangle as long as it was;
    the wood is simplified apart. A share of them (`keep`) stays, wider by what is
    missing: half of them, 7 mm wide, cannot be told from all of them at 3.4 mm two
    steps away, for half the size. A quarter, longer too, and the pine is a palm."""
    co, uv, tris = m["co"], m["uv"], m["tris"]
    comp, n = mu.islands(len(co), tris, co, weld=1e-5); count = np.bincount(comp, minlength=n)
    area = np.bincount(comp, weights=mu.tri_area(co, tris), minlength=n)
    is_needle = count <= cfg["max_tris"]
    wood = tris[~is_needle[comp]]
    wood_pts = co[np.unique(wood)] if len(wood) else co
    wood_pts = wood_pts[:: max(1, len(wood_pts) // 300)]
    order = np.argsort(comp, kind="stable"); starts = np.concatenate([[0], np.cumsum(count)])
    ncos, nuvs = [], []
    for c in np.flatnonzero(is_needle):
        if rng.random() > cfg.get("keep", 1.0): continue
        v = np.unique(tris[order[starts[c]:starts[c + 1]]]); p = co[v]; q = p - p.mean(0)
        _, s, vt = np.linalg.svd(q, full_matrices=False); along = q @ vt[0]
        a, b = v[np.argmin(along)], v[np.argmax(along)]
        da = np.min(np.linalg.norm(wood_pts - co[a], axis=1)); db = np.min(np.linalg.norm(wood_pts - co[b], axis=1))
        base, tip = (a, b) if da <= db else (b, a)
        d = co[tip] - co[base]; length = np.linalg.norm(d)
        if length < 1e-4: continue
        d /= length; side = vt[1] - d * (vt[1] @ d); side /= max(np.linalg.norm(side), 1e-9)
        # A random turn around the needle, so a twig is never seen all edge on.
        ang = rng.random() * np.pi; side = side * np.cos(ang) + np.cross(d, side) * np.sin(ang)
        # The needle of the pack is a cross of two strips: from any side one sees
        # about half of its area. A triangle of that area is twice as wide at its base.
        width = np.clip(area[c] * 0.5 / length * 2.0 / cfg.get("keep", 1.0), 0.002, 0.014)
        ncos.append(np.array([co[base] - side * width / 2, co[base] + side * width / 2, co[tip]]))
        u0, u1 = uv[v][:, 0].min(), uv[v][:, 0].max()
        nuvs.append(np.array([[u0, uv[base][1]], [u1, uv[base][1]], [(u0 + u1) / 2, uv[tip][1]]]))
    nco = np.vstack(ncos).astype(np.float32); nuv = np.vstack(nuvs).astype(np.float32)
    return (nco, nuv, np.arange(len(nco)).reshape(-1, 3)), (co, uv, wood) if len(wood) else None

def picture(glb, folder, file, size, key, leafy, cfg, kind):
    """A picture of the pack, by the side of the model and shared by every specimen."""
    def make():
        if kind == "albedo":
            im = F.tex(os.path.join(folder, file), size, gain=cfg.get("leaf_gain", 1.0) if leafy else cfg.get("bark_gain", 1.0), saturation=cfg.get("leaf_saturation", 1.0) if leafy else 1.0, tint=cfg.get("leaf_tint") if leafy else None)
            if leafy and "dead_gain" in cfg:
                # Twigs and dead needles share the picture with the green ones, are lighter
                # than them, and turn a wood of pines brown from far away.
                a = np.asarray(im).astype(np.float32); dead = np.clip((a[..., 0] - a[..., 1]) / 12 + 0.5, 0, 1)[..., None]
                im = Image.fromarray((a * (1 + (cfg["dead_gain"] - 1) * dead) + 0.5).astype(np.uint8))
            return im
        if kind == "normal": return F.tex(os.path.join(folder, file), size)
        im = F.tex(os.path.join(folder, file), size, zero_blue=True)
        if leafy:
            # Leaves are matt from where one usually looks at a tree: every pixel is
            # another leaf at another angle, and a glossy one mirrors the sky as a
            # grey sparkle all over a crown in the shade.
            a = np.asarray(im).astype(np.float32) / 255; a[..., 1] = 0.7 + 0.3 * a[..., 1]
            im = Image.fromarray((a * 255 + 0.5).astype(np.uint8))
        return im
    return glb.file(f"textures/{key}_{kind}.jpg", make)

def convert(pack, out, cfg):
    name = cfg["name"]; t = stxml.load(os.path.join(pack, cfg["xml"])); folder = os.path.dirname(os.path.join(pack, cfg["xml"]))
    rng = np.random.default_rng(cfg.get("seed", 1)); leaf_mats = set(cfg["leaf_mats"])
    # --- what to simplify: the wood, one mesh per material, and every leaf on its own
    by_mat = collections.defaultdict(list)
    for b in t["branches"]: by_mat[b["mat"]].append(branch_mesh(b))
    total = sum(len(tr) for parts in by_mat.values() for _, _, tr in parts)
    jobs, keys = [], []
    for mat, parts in by_mat.items():
        co, uv, tr = merge(parts); jobs.append((co, uv, tr, min(1.0, cfg["trunk_tris"] / total))); keys.append(("wood", mat))
    used = collections.Counter(int(m) for l in t["leaves"] for m in l["mesh"][l["scale"] != 0])
    pieces = {}
    for mid, places in used.items():
        m = t["meshes"][mid]; pieces[mid] = []
        if cfg.get("needles") and places > 1:
            green, wood = needles(m, cfg["needles"], rng); pieces[mid].append(green)
            if wood is not None: jobs.append((*wood, cfg["needles"]["wood_ratio"])); keys.append(("twig", mid))
            continue
        comp, n = mu.islands(len(m["co"]), m["tris"], m["co"], weld=1e-5)
        ratio = cfg["twig_ratio"] if places > 1 else cfg.get("bough_ratio", cfg["twig_ratio"])
        for c in range(n):
            tr = m["tris"][comp == c]; v, inv = np.unique(tr, return_inverse=True); piece = (m["co"][v], m["uv"][v], inv.reshape(-1, 3))
            target = max(cfg["leaf_min_tris"], int(round(len(tr) * ratio)))
            if len(tr) <= target: pieces[mid].append(piece)
            else: jobs.append((*piece, target / len(tr))); keys.append(("twig", mid))
    print(name, "simplifying", len(jobs), "pieces"); sys.stdout.flush()
    wood = {}
    for (kind, k), r in zip(keys, F.decimate(jobs)):
        if not len(r[1]): continue
        if kind == "wood": wood[k] = F.unweld(*r)
        else: pieces[k].append(F.unweld(*r))
    pieces = {mid: merge(p) for mid, p in pieces.items() if p}
    # --- the places
    places = collections.defaultdict(list)
    for l in t["leaves"]:
        for i in np.flatnonzero(l["scale"]):
            mid = int(l["mesh"][i])
            if mid not in pieces: continue
            # Every twig its own tone: a little lighter or darker, and towards yellow
            # or towards blue-green. A crown of one green is a plastic tree.
            hue = (rng.random() - 0.5) * 2 * cfg.get("hue", 0.12)
            shade = (1.0 - cfg.get("variation", 0.1) * rng.random() * 2) * np.array([1 + hue * 0.9, 1.0, 1 - hue * 1.2])
            places[(l["mat"], mid)].append((l["pos"][i], F.axis_angle(l["axis"][i], l["angle"][i]) * l["scale"][i], np.clip(shade, 0, 1)))
    # The leaf area of the crown, in points: what shades the rest.
    occ_p, occ_a = [], []
    for (_, mid), list_ in places.items():
        co, _, tr = pieces[mid]; mid_p, area = co[tr].mean(1), mu.tri_area(co, tr)
        step = max(1, len(tr) // 200); pick = slice(None, None, step); share = area.sum() / max(area[pick].sum(), 1e-12)
        for pos, r, _ in list_: occ_p.append(mid_p[pick] @ r.T + pos); occ_a.append(area[pick] * share * abs(np.linalg.det(r)) ** (2 / 3))
    occ_p = np.vstack(occ_p).astype(np.float32); occ_a = np.concatenate(occ_a).astype(np.float32)
    top = float(max(occ_p[:, 2].max(), max(w[0][:, 2].max() for w in wood.values()))); axis_xy = np.average(occ_p[:, :2], axis=0, weights=occ_a); crown_z = np.average(occ_p[:, 2], weights=occ_a)
    floor, power = cfg.get("ao_floor", 0.3), cfg.get("ao_power", 0.6)
    seen = F.sky(np.vstack([occ_p, [[*axis_xy, 0.0]]]), np.append(occ_a, 0), voxel=cfg.get("voxel", 0.3), extinction=cfg.get("extinction", 0.5))
    def light(points): return np.clip(floor + (1 - floor) * seen(points) ** power, 0, 1)
    def lean(points):
        """Away from the middle of the crown: it takes the light as one rounded body,
        so its sunny side and its shaded side tell apart."""
        o = points - np.array([axis_xy[0], axis_xy[1], crown_z - (top - crown_z) * 0.6]); return o / np.maximum(np.linalg.norm(o, axis=-1, keepdims=True), 1e-6) * cfg.get("crown_normals", 0.6)
    glb = F.Glb(out); stats = collections.Counter()
    def material(mat):
        maps = t["materials"][mat]["maps"]; leafy = mat in leaf_mats; size = cfg.get("leaf_tex", 2048) if leafy else cfg.get("bark_tex", 2048)
        key = cfg["textures"][mat]; normal = cfg.get("normal_override", {}).get(mat, maps.get("Normal")); orm = maps.get("Roughness") or maps.get("Metallic")
        pic = lambda file, kind: picture(glb, folder, file, size, key, leafy, cfg, kind) if file else None
        return glb.material(key, pic(maps["Color"], "albedo"), pic(normal, "normal"), pic(orm, "orm"), double_sided=leafy, occlusion=not leafy)
    white = lambda ao: np.column_stack([np.ones((len(ao), 3), np.float32), ao])
    for mat, (co, uv, tr) in wood.items():
        n = F.smooth_normals(co, tr); glb.primitive(co, n, uv, tr, material(mat), white(light(co + n * 0.03))); stats["wood"] += len(tr)
    for mat in sorted({mat for mat, _ in places}):
        mine = {mid: p for (m, mid), p in places.items() if m == mat}; base, parts = [], []
        # The twigs at the ends of the tree stay written out: a program that does not
        # know assemblies still sees how large it is.
        tips = {}; all_pos = [(tuple(p[0]), mid, i) for mid, list_ in mine.items() for i, p in enumerate(list_)]
        for axis in range(3): tips.update({(mid, i): 1 for _, mid, i in (min(all_pos, key=lambda e: e[0][axis]), max(all_pos, key=lambda e: e[0][axis]))})
        for mid, list_ in mine.items():
            co, uv, tr = pieces[mid]; n = F.smooth_normals(co, tr)
            # Inside a twig: its heart is a little darker than its leaves.
            own = np.clip(1.0 - cfg.get("twig_shade", 0.25) * np.exp(-np.linalg.norm(co - co.mean(0), axis=1) / (np.ptp(co, 0).max() * 0.25)), 0, 1)
            alone = len(list_) == 1; rest = []
            centre = np.array([r @ co.mean(0) + pos for pos, r, _ in list_]); ao = light(centre); away = lean(centre)
            for i, (pos, r, shade) in enumerate(list_):
                if not (alone or (mid, i) in tips): rest.append(i); continue
                turned = n @ (r / np.cbrt(np.linalg.det(r))).T; bent = turned + np.where((turned @ away[i])[:, None] < 0, -away[i], away[i])
                bent /= np.maximum(np.linalg.norm(bent, axis=1, keepdims=True), 1e-9); at = co @ r.T + pos
                base.append((at, bent, uv, tr, np.column_stack([np.tile(shade, (len(co), 1)), (light(at) if alone else np.full(len(co), ao[i])) * own])))
            if rest:
                parts.append(glb.part(co, n, uv, tr, white(own), np.array([list_[i][0] for i in rest]), np.array([list_[i][1] for i in rest]), away[rest], np.column_stack([np.array([list_[i][2] for i in rest]), ao[rest]])))
            stats["leaves"] += len(tr) * len(list_)
        offsets = np.cumsum([0] + [len(b[0]) for b in base[:-1]])
        glb.primitive(*(np.vstack([b[k] for b in base]).astype(np.float32) for k in range(3)), np.vstack([b[3] + o for b, o in zip(base, offsets)]), material(mat), np.vstack([b[4] for b in base]), parts=parts)
    size = glb.save(os.path.join(out, name + ".gltf"), name)
    print(name, dict(stats), "twigs", sum(len(p) for p in places.values()), f"{size/1e6:.2f} MB", "height", round(top, 1), "mean occlusion", round(float(light(occ_p[::97]).mean()), 2)); sys.stdout.flush()

PINE = dict(leaf_mats=[2], trunk_tris=50000, twig_ratio=0.05, bough_ratio=0.12, leaf_min_tris=10, needles=dict(max_tris=16, wood_ratio=0.014, keep=0.5),
            leaf_gain=1.0, leaf_tint=(0.92, 0.97, 1.0), dead_gain=0.8, crown_normals=0.5, variation=0.16, hue=0.16, textures={0: "pine_bark", 1: "pine_cut", 2: "pine_needles"})
MAPLE = dict(leaf_mats=[1], trunk_tris=40000, twig_ratio=0.05, leaf_min_tris=10, leaf_gain=1.1, crown_normals=0.6, variation=0.14, hue=0.14, bark_tex=8192,
             normal_override={0: "T_MapleBark_A3_Mold_Normal2_0e6885407695.jpg"}, textures={0: "maple_bark", 1: "maple_leaves"})
ASH = dict(leaf_mats=[1], trunk_tris=40000, twig_ratio=0.09, leaf_min_tris=8, leaf_gain=1.1, crown_normals=0.6, variation=0.14, hue=0.14, bark_tex=4096, textures={0: "ash_bark", 1: "ash_leaves"})
YOUNG = dict(leaf_mats=[1], trunk_tris=15000, twig_ratio=0.1, leaf_min_tris=6, leaf_gain=1.1, crown_normals=0.5, voxel=0.2, variation=0.14, hue=0.14, textures={0: "young_bark", 1: "young_leaves"})
def one(kind, name, xml, seed, **more): return name, dict(kind, name=name, xml="biome/" + xml, seed=seed, **more)
CONFIGS = dict([
    one(PINE, "pine_a", "Pine_A/model/SM_Pine_A1_1.xml", 1),
    one(PINE, "pine_b", "Pine_A/model/SM_Pine_A2_1.xml", 2),
    one(PINE, "pine_c", "Pine_A/model/SM_Pine_A4_1.xml", 3, needles=dict(max_tris=16, wood_ratio=0.014, keep=0.35)),
    one(MAPLE, "maple_a", "Maple_A/model/SM_Maple_A1_5.xml", 4),
    one(MAPLE, "maple_b", "Maple_A/model/SM_Maple_A1_6.xml", 5),
    one(MAPLE, "maple_young_a", "Maple_A/model/SM_Maple_A3_1.xml", 6, trunk_tris=12000, voxel=0.2),
    one(MAPLE, "maple_young_b", "Maple_A/model/SM_Maple_A3_3.xml", 7, trunk_tris=8000, voxel=0.2),
    one(ASH, "ash", "Ash_Tree_A/model/SM_AshTree_A2_01.xml", 8),
    one(YOUNG, "young_tree_a", "Tree_A/model/SM_Tree_A_Young_A2_1.xml", 9),
    one(YOUNG, "young_tree_b", "Tree_A/model/SM_Tree_A_Young_A3_1.xml", 10),
    one(YOUNG, "young_tree_c", "Tree_A/model/SM_Tree_A_Young_A5_1.xml", 11),
])
if __name__ == "__main__":
    pack, out = sys.argv[1:3]
    for n in sys.argv[3:] or CONFIGS: convert(pack, out, CONFIGS[n])
