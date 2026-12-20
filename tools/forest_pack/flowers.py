"""Small meadow flowers, generated: a handful of stems with a head of petals each,
coloured by vertex (no texture). python flowers.py <out folder>"""
import sys, os, numpy as np
import forest as F

STEM = (0.07, 0.14, 0.03)
KINDS = {
    # name: (petal colours with weights, centre colour, petals, head radius m, height m, flowers per clump, clump radius m)
    "flowers_a": dict(petals=[((0.80, 0.80, 0.74), 3), ((0.74, 0.52, 0.03), 2)], centre=(0.70, 0.45, 0.02), count=(6, 9), radius=(0.014, 0.022), height=(0.26, 0.46), flowers=9, spread=0.30, seed=1),
    "flowers_b": dict(petals=[((0.24, 0.13, 0.46), 3), ((0.55, 0.20, 0.33), 1), ((0.30, 0.25, 0.62), 1)], centre=(0.75, 0.6, 0.1), count=(5, 5), radius=(0.012, 0.018), height=(0.22, 0.40), flowers=8, spread=0.24, seed=2),
}

def build(cfg):
    rng = np.random.default_rng(cfg["seed"]); co, col, tr = [], [], []
    def tri(a, b, c, colour, ao):
        n = np.cross(b - a, c - a)
        if n[2] < 0: b, c = c, b  # the face looks up: the renderer turns it for who looks from below
        i = len(co); co.extend([a, b, c]); col.extend([(*colour, ao)] * 3); tr.append([i, i + 1, i + 2])
    weights = np.array([w for _, w in cfg["petals"]], float)
    for _ in range(cfg["flowers"]):
        ang = rng.uniform(0, 2 * np.pi); dist = cfg["spread"] * np.sqrt(rng.random())
        foot = np.array([np.cos(ang) * dist, np.sin(ang) * dist, 0.0]); h = rng.uniform(*cfg["height"])
        lean = np.array([rng.normal(0, 0.12), rng.normal(0, 0.12), 1.0]); lean /= np.linalg.norm(lean)
        top = foot + lean * h; mid = foot + lean * h * 0.5 + np.array([rng.normal(0, 0.01), rng.normal(0, 0.01), 0])
        # Stem: two thin crossed strips, darker at the foot.
        for side in (np.array([1.0, 0, 0]), np.array([0, 1.0, 0])):
            w = side * 0.0016
            tri(foot - w, foot + w, mid + w, STEM, 0.45); tri(foot - w, mid + w, mid - w, STEM, 0.6)
            tri(mid - w, mid + w, top, STEM, 0.9)
        petal = np.array(cfg["petals"][rng.choice(len(weights), p=weights / weights.sum())][0]) * rng.uniform(0.85, 1.0)
        n = int(rng.integers(cfg["count"][0], cfg["count"][1] + 1)); r = rng.uniform(*cfg["radius"])
        # The head looks up and a little towards where the stem leans.
        up = lean + np.array([0, 0, 0.8]); up /= np.linalg.norm(up)
        a = np.cross(up, [1.0, 0, 0]); a /= np.linalg.norm(a); b = np.cross(up, a); turn = rng.uniform(0, 2 * np.pi)
        for k in range(n):
            t0 = turn + 2 * np.pi * (k - 0.36) / n; t1 = turn + 2 * np.pi * (k + 0.36) / n; tm = turn + 2 * np.pi * k / n
            droop = up * r * rng.uniform(0.05, 0.3)
            p0 = top + (a * np.cos(t0) + b * np.sin(t0)) * r * 0.62 + droop * 0.5
            p1 = top + (a * np.cos(t1) + b * np.sin(t1)) * r * 0.62 + droop * 0.5
            tip = top + (a * np.cos(tm) + b * np.sin(tm)) * r + droop
            tri(top, p0, p1, petal, 1.0); tri(p0, tip, p1, petal, 1.0)
        c = top + up * r * 0.12
        for k in range(5):
            t0 = 2 * np.pi * k / 5; t1 = 2 * np.pi * (k + 1) / 5
            tri(c, top + (a * np.cos(t0) + b * np.sin(t0)) * r * 0.3 + up * r * 0.06, top + (a * np.cos(t1) + b * np.sin(t1)) * r * 0.3 + up * r * 0.06, cfg["centre"], 1.0)
    co = np.array(co, np.float32); tr = np.array(tr)
    return co, np.array(col, np.float32), tr

def convert(out, name):
    co, col, tr = build(KINDS[name])
    n = F.smooth_normals(co, tr); n = np.where((n[:, 2] < 0)[:, None], -n, n)
    n = n + np.array([0, 0, 0.6]); n = (n / np.linalg.norm(n, axis=1, keepdims=True)).astype(np.float32)
    glb = F.Glb(); m = glb.material(name, roughness=0.65, double_sided=True)
    glb.primitive(co, n, np.zeros((len(co), 2), np.float32), tr, m, col)
    print(name, len(tr), "triangles", glb.save(os.path.join(out, name + ".glb"), name), "bytes")

if __name__ == "__main__":
    for name in sys.argv[2:] or KINDS: convert(sys.argv[1], name)
