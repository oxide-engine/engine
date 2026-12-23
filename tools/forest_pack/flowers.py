"""Small meadow flowers, generated: a handful of stems with a head of petals each,
coloured by vertex (no texture). python flowers.py <out folder>"""
import sys, os, numpy as np
import forest as F

STEM = (0.07, 0.14, 0.03)
# The outline of a petal: how far from the centre (share of the head's radius) and how
# wide there (share of the room one petal has around the head).
RAY = [(0.20, 0.55), (0.55, 0.95), (0.86, 0.80), (1.0, 0.30)]        # long, as those of a daisy
ROUND = [(0.10, 0.25), (0.45, 0.85), (0.78, 1.10), (0.95, 0.80), (1.03, 0.30)]  # broad, as those of a violet
KINDS = {
    # name: (petal colours with weights, centre colour, petals, head radius m, height m, flowers per clump, clump radius m)
    "flowers_a": dict(petals=[((0.80, 0.80, 0.74), 3), ((0.74, 0.52, 0.03), 2)], centre=(0.70, 0.45, 0.02), outline=RAY, count=(15, 21), radius=(0.015, 0.023), height=(0.26, 0.46), flowers=9, spread=0.30, seed=1),
    "flowers_b": dict(petals=[((0.24, 0.13, 0.46), 3), ((0.55, 0.20, 0.33), 1), ((0.30, 0.25, 0.62), 1)], centre=(0.75, 0.6, 0.1), outline=ROUND, count=(5, 5), radius=(0.012, 0.018), height=(0.22, 0.40), flowers=8, spread=0.24, seed=2),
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
        ring = lambda t, d, lift: top + (a * np.cos(t) + b * np.sin(t)) * r * d + up * r * lift
        for k in range(n):
            # No two petals alike: length, width, how much they hang at the tip, shade.
            tm = turn + 2 * np.pi * (k + rng.uniform(-0.12, 0.12)) / n; long = rng.uniform(0.88, 1.06); wide = rng.uniform(0.85, 1.05)
            droop = rng.uniform(0.0, 0.28); shade = petal * rng.uniform(0.88, 1.0); before = None
            for d, w in cfg["outline"]:
                half = np.pi / n * w * wide / max(d, 0.45); lift = 0.10 + 0.10 * d - droop * d * d
                edge = (ring(tm - half, d * long, lift), ring(tm, d * long * 1.02, lift - 0.05), ring(tm + half, d * long, lift))
                colour, ao = shade * (0.72 + 0.28 * min(d / 0.5, 1.0)), 0.7 + 0.3 * min(d / 0.5, 1.0)
                if before is not None:
                    for i in (0, 1):
                        tri(before[i], edge[i], edge[i + 1], colour, ao); tri(before[i], edge[i + 1], before[i + 1], colour, ao)
                before = edge
        # The centre is a little dome.
        rings = ((0.30, 0.08), (0.20, 0.17), (0.0, 0.21)); sides = 9
        for (d0, l0), (d1, l1) in zip(rings, rings[1:]):
            for k in range(sides):
                t0, t1 = 2 * np.pi * k / sides, 2 * np.pi * (k + 1) / sides; colour = np.array(cfg["centre"]) * (0.8 if d0 > 0.25 else 1.0)
                tri(ring(t0, d0, l0), ring(t1, d0, l0), ring(t1, d1, l1), colour, 1.0)
                if d1 > 0: tri(ring(t0, d0, l0), ring(t1, d1, l1), ring(t0, d1, l1), colour, 1.0)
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
