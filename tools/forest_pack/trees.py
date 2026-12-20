"""Trees of the forest pack -> one GLB each for the Landscape template.
python trees.py <pack folder> <out folder> [name ...]"""
import sys, os, numpy as np, collections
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

def needle_template(m, cfg, rng):
    """A twig of needles: every needle becomes one tapered triangle, a share of them
    stays (wider and a little longer), the wood is simplified apart."""
    co, uv, tris = m["co"], m["uv"], m["tris"]
    comp, n = mu.islands(len(co), tris, co, weld=1e-5); count = np.bincount(comp, minlength=n)
    is_needle = count <= cfg["needle_max_tris"]
    wood_t = tris[~is_needle[comp]]
    wood_pts = co[np.unique(wood_t)] if len(wood_t) else co
    wood_pts = wood_pts[:: max(1, len(wood_pts) // 300)]
    order = np.argsort(comp, kind="stable"); starts = np.concatenate([[0], np.cumsum(count)])
    ncos, nuvs = [], []
    ids = np.flatnonzero(is_needle); keep = ids[rng.random(len(ids)) < cfg["needle_keep"]]
    for c in keep:
        v = np.unique(tris[order[starts[c]:starts[c + 1]]]); p = co[v]; centre = p.mean(0); q = p - centre
        _, s, vt = np.linalg.svd(q, full_matrices=False); axis = vt[0]; along = q @ axis
        a, b = v[np.argmin(along)], v[np.argmax(along)]
        da = np.min(np.linalg.norm(wood_pts - co[a], axis=1)); db = np.min(np.linalg.norm(wood_pts - co[b], axis=1))
        base, tip = (a, b) if da <= db else (b, a)
        d = co[tip] - co[base]; length = np.linalg.norm(d)
        if length < 1e-4: continue
        d /= length; side = vt[1] - d * (vt[1] @ d); side /= max(np.linalg.norm(side), 1e-9)
        # Around the needle every way is good: a random turn, so a twig is never seen edge on.
        ang = rng.random() * np.pi; side = side * np.cos(ang) + np.cross(d, side) * np.sin(ang)
        width = max(2 * s[1] / np.sqrt(len(v)) * 2.0, 0.0015) * cfg["needle_widen"]
        tipp = co[base] + d * length * cfg["needle_lengthen"]
        ncos.append(np.array([co[base] - side * width / 2, co[base] + side * width / 2, tipp]))
        u0, u1 = uv[v][:, 0].min(), uv[v][:, 0].max(); um = (u0 + u1) / 2
        nuvs.append(np.array([[u0, uv[base][1]], [u1, uv[base][1]], [um, uv[tip][1]]]))
    nco = np.vstack(ncos).astype(np.float32); nuv = np.vstack(nuvs).astype(np.float32); ntr = np.arange(len(nco)).reshape(-1, 3)
    return (nco, nuv, ntr), (co, uv, wood_t) if len(wood_t) else None

def convert(pack, out, cfg):
    name = cfg["name"]; t = stxml.load(os.path.join(pack, cfg["xml"])); folder = os.path.dirname(os.path.join(pack, cfg["xml"]))
    rng = np.random.default_rng(cfg.get("seed", 1))
    leaf_mats = set(cfg["leaf_mats"])
    # --- wood: trunk and branches, one mesh per material
    by_mat = collections.defaultdict(list)
    for b in t["branches"]: by_mat[b["mat"]].append(branch_mesh(b))
    total = sum(len(tr) for parts in by_mat.values() for _, _, tr in parts)
    jobs, keys = [], []
    for mat, parts in by_mat.items():
        co, uv, tr = merge(parts); jobs.append((co, uv, tr, min(1.0, cfg["trunk_tris"] / total))); keys.append(mat)
    # --- twigs
    used = collections.Counter()
    for l in t["leaves"]:
        for mid in l["mesh"][l["scale"] != 0]: used[int(mid)] += 1
    templates = {}; twig_jobs, twig_keys = [], []
    for mid, cnt in used.items():
        m = t["meshes"][mid]
        if cfg.get("needles") and cnt >= cfg["needles"]["min_instances"]:
            needles, wood = needle_template(m, cfg["needles"], rng)
            templates[mid] = [needles]
            if wood is not None:
                twig_jobs.append((*wood, cfg["needles"]["wood_ratio"])); twig_keys.append((mid, None))
            continue
        comp, n = mu.islands(len(m["co"]), m["tris"], m["co"], weld=1e-5); count = np.bincount(comp, minlength=n)
        templates[mid] = []
        ratio = cfg["twig_ratio"] if cnt > 1 else cfg.get("bough_ratio", cfg["twig_ratio"])
        for c in range(n):
            tr = m["tris"][comp == c]; v, inv = np.unique(tr, return_inverse=True)
            target = max(cfg["leaf_min_tris"], int(round(len(tr) * ratio)))
            if len(tr) <= target:
                templates[mid].append((m["co"][v], m["uv"][v], inv.reshape(-1, 3)))
            else:
                twig_jobs.append((m["co"][v], m["uv"][v], inv.reshape(-1, 3), target / len(tr))); twig_keys.append((mid, c))
    print(name, "decimating", len(jobs), "wood meshes and", len(twig_jobs), "twig pieces"); sys.stdout.flush()
    res = F.decimate(jobs + twig_jobs)
    wood = {mat: F.unweld(*r) for mat, r in zip(keys, res[:len(jobs)])}
    for (mid, _), r in zip(twig_keys, res[len(jobs):]):
        if len(r[1]): templates[mid].append(F.unweld(*r))
    templates = {mid: merge(parts) for mid, parts in templates.items() if parts}
    # --- instances
    leaves = collections.defaultdict(list)
    for l in t["leaves"]:
        for i in range(len(l["scale"])):
            mid = int(l["mesh"][i])
            if l["scale"][i] == 0 or mid not in templates: continue
            co, uv, tr = templates[mid]
            r = F.axis_angle(l["axis"][i], l["angle"][i]) * l["scale"][i]
            # Every twig its own tone: a little lighter or darker, and towards yellow
            # or towards blue-green. A crown of one green is a plastic tree.
            hue = (rng.random() - 0.5) * 2 * cfg.get("hue", 0.12)
            shade = (1.0 - cfg.get("variation", 0.1) * rng.random() * 2) * np.array([1 + hue * 0.9, 1.0, 1 - hue * 1.2])
            leaves[l["mat"]].append(((co @ r.T + l["pos"][i]).astype(np.float32), uv, tr, np.clip(shade, 0, 1).astype(np.float32)))
    glb = F.Glb(); stats = {}
    all_leaf_pts, all_leaf_area = [], []
    built = []
    for mat, parts in leaves.items():
        co, uv, tr = merge([(c, u, t_) for c, u, t_, _ in parts])
        shade = np.vstack([np.tile(s, (len(c), 1)) for c, _, _, s in parts])
        built.append((mat, co, uv, tr, shade, True))
        all_leaf_pts.append(co[tr].mean(1)); all_leaf_area.append(mu.tri_area(co, tr))
    for mat, (co, uv, tr) in wood.items(): built.append((mat, co, uv, tr, np.ones((len(co), 3), np.float32), False))
    occ_p = np.vstack(all_leaf_pts); occ_a = np.concatenate(all_leaf_area)
    top = max(b[1][:, 2].max() for b in built); axis_xy = np.average(occ_p[:, :2], axis=0, weights=occ_a)
    crown_z = np.average(occ_p[:, 2], weights=occ_a)
    for mat, co, uv, tr, shade, is_leaf in built:
        n = F.smooth_normals(co, tr)
        vis = F.sky_visibility(co + n * 0.02, occ_p, occ_a * cfg.get("area_gain", 1.0), voxel=cfg.get("voxel", 0.25), extinction=cfg.get("extinction", 0.5))
        ao = np.clip(cfg.get("ao_floor", 0.3) + (1 - cfg.get("ao_floor", 0.3)) * vis ** cfg.get("ao_power", 0.6), 0, 1)
        if is_leaf:
            # The crown as one rounded body: normals lean away from its middle, so the
            # sunny side and the shaded side tell apart. They stay on their own side
            # of the leaf (the renderer turns them towards who looks).
            outward = co - np.array([axis_xy[0], axis_xy[1], crown_z - (top - crown_z) * 0.6]); outward /= np.maximum(np.linalg.norm(outward, axis=1, keepdims=True), 1e-6)
            flip = np.sum(n * outward, axis=1) < 0
            bent = n + np.where(flip[:, None], -outward, outward) * cfg.get("crown_normals", 0.6)
            n = (bent / np.maximum(np.linalg.norm(bent, axis=1, keepdims=True), 1e-9)).astype(np.float32)
        color = np.column_stack([shade, ao]).astype(np.float32)
        maps = t["materials"][mat]["maps"]; leafy = mat in leaf_mats
        size = cfg.get("leaf_tex", 1024) if leafy else cfg.get("bark_tex", 1024)
        alb = glb.image(maps["Color"], F.tex(os.path.join(folder, maps["Color"]), size, gain=cfg.get("leaf_gain", 1.0) if leafy else cfg.get("bark_gain", 1.0), saturation=cfg.get("leaf_saturation", 1.0) if leafy else 1.0))
        nrm_file = cfg.get("normal_override", {}).get(mat, maps.get("Normal"))
        nrm = glb.image(nrm_file, F.tex(os.path.join(folder, nrm_file), size), quality=92) if nrm_file else None
        orm_file = maps.get("Roughness") or maps.get("Metallic")
        orm_im = F.tex(os.path.join(folder, orm_file), size, zero_blue=True) if orm_file else None
        if orm_im is not None and leafy:
            # Leaves are matt from where one usually looks at a tree: every pixel is
            # another leaf at another angle, and a glossy one mirrors the sky as a
            # grey sparkle all over a crown in the shade.
            a = np.asarray(orm_im).astype(np.float32) / 255; a[..., 1] = 0.86 + 0.14 * a[..., 1]
            from PIL import Image as _I; orm_im = _I.fromarray((a * 255 + 0.5).astype(np.uint8))
        orm = glb.image(orm_file + "#orm", orm_im) if orm_im is not None else None
        m = glb.material(f"{name}_{'leaves' if leafy else 'bark'}_{mat}", alb, nrm, orm, roughness=cfg.get("leaf_roughness", 0.7) if leafy else 1.0, double_sided=leafy, occlusion=not leafy)
        glb.primitive(co, n, uv, tr, m, color)
        stats[f"{'leaves' if leafy else 'wood'}_{mat}"] = (len(tr), round(float(ao.mean()), 2))
    size = glb.save(os.path.join(out, name + ".glb"), name)
    print(name, stats, "total tris", sum(s[0] for s in stats.values()), f"{size/1e6:.1f} MB", "height", round(float(top), 1)); sys.stdout.flush()

CONFIGS = {
    "pine": dict(name="pine", xml="biome/Pine_A/model/SM_Pine_A1_1.xml", leaf_mats=[2], trunk_tris=40000, twig_ratio=0.05, bough_ratio=0.05, leaf_min_tris=10,
                 needles=dict(min_instances=20, needle_max_tris=16, needle_keep=0.24, needle_widen=3.8, needle_lengthen=1.5, wood_ratio=0.02),
                 leaf_roughness=1.0, leaf_gain=1.2, leaf_saturation=1.12, crown_normals=0.5, area_gain=1.0, voxel=0.3, variation=0.16, hue=0.16),
    "maple": dict(name="maple", xml="biome/Maple_A/model/SM_Maple_A1_5.xml", leaf_mats=[1], trunk_tris=40000, twig_ratio=0.024, leaf_min_tris=10,
                  leaf_roughness=1.0, leaf_gain=1.1, crown_normals=0.6, voxel=0.3, variation=0.14, hue=0.14, normal_override={0: "T_MapleBark_A3_Mold_Normal2_0e6885407695.jpg"}),
    "young_tree": dict(name="young_tree", xml="biome/Tree_A/model/SM_Tree_A_Young_A2_1.xml", leaf_mats=[1], trunk_tris=15000, twig_ratio=0.07, leaf_min_tris=4,
                       leaf_roughness=1.0, leaf_gain=1.1, crown_normals=0.5, voxel=0.2, variation=0.14, hue=0.14),
}
if __name__ == "__main__":
    pack, out = sys.argv[1:3]
    for n in sys.argv[3:] or CONFIGS: convert(pack, out, CONFIGS[n])
