import numpy as np
def islands(nverts, tris, co=None, weld=None):
    """Connected components of a triangle mesh. With `weld` (metres) vertices at the
    same place count as one. Returns a component id per triangle and the count."""
    idx = np.arange(nverts)
    if weld is not None and co is not None:
        q = np.round(co / weld).astype(np.int64)
        _, idx = np.unique(q, axis=0, return_inverse=True)
        idx = idx.ravel()
    t = idx[tris]
    n = int(idx.max()) + 1
    parent = np.arange(n)
    def find(a):
        while True:
            p = parent[a]; pp = parent[p]
            if np.array_equal(p, pp): return p
            parent[a] = pp; a = pp
    # iterative label propagation (vectorised union-find)
    lab = np.arange(n)
    while True:
        m = np.minimum(np.minimum(lab[t[:, 0]], lab[t[:, 1]]), lab[t[:, 2]])
        new = lab.copy()
        for k in range(3): np.minimum.at(new, t[:, k], m)
        new = new[new]  # pointer jumping
        if np.array_equal(new, lab): break
        lab = new
    comp = lab[t[:, 0]]
    u, inv = np.unique(comp, return_inverse=True)
    return inv, len(u)
def tri_area(co, tris):
    a, b, c = co[tris[:, 0]], co[tris[:, 1]], co[tris[:, 2]]
    return 0.5 * np.linalg.norm(np.cross(b - a, c - a), axis=1)
