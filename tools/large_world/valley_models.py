"""The models of the template Large World Sample: houses, barns and a chapel of a mountain
valley, and what stands around them. Every plank, shingle and stone is there: they are made for
virtual geometry. Made here (MIT OR Apache-2.0, as the engine).

Everything is written in the axes of the engine (docs/axes.md): the front of a model looks along
X, Y is its right, Z is up, metres. `Model.write` turns it into glTF's.
"""
import json
import math
from pathlib import Path

import numpy as np

STONE = dict(images=("../ground/rock.jpg", "../ground/rock_normal.png"), roughness=0.92)
MATERIALS = {
    "Wood": dict(images=("textures/wood.jpg", "textures/wood_normal.jpg"), roughness=0.82),
    "Stone": STONE,
    "Plaster": dict(images=("textures/plaster.jpg", "textures/plaster_normal.jpg"), roughness=0.93),
    "Bark": dict(images=("../foliage/textures/pine_bark_albedo.jpg", "../foliage/textures/pine_bark_normal.jpg"), roughness=0.95),
    "Cut": dict(images=("../foliage/textures/pine_cut_albedo.jpg", "../foliage/textures/pine_cut_normal.jpg"), roughness=0.85),
    "Straw": dict(images=("textures/straw.jpg", "textures/straw_normal.jpg"), roughness=0.95),
    "Cloth": dict(images=("textures/cloth.jpg", "textures/cloth_normal.jpg"), roughness=0.95),
    "Iron": dict(color=(0.09, 0.09, 0.095), roughness=0.55, metallic=0.85),
    "Glass": dict(color=(0.022, 0.03, 0.036), roughness=0.07),
    "Light": dict(color=(0.9, 0.75, 0.5), roughness=0.4, emissive=(1.0, 0.62, 0.25)),
    "Leaves": dict(color=(1.0, 1.0, 1.0), roughness=0.9),
    "Ash": dict(color=(0.03, 0.028, 0.026), roughness=1.0),
    "Water": dict(color=(0.02, 0.035, 0.035), roughness=0.05),
}
# Metres covered by one repetition of the texture.
TILING = {"Stone": 1.7, "Plaster": 2.6, "Bark": 1.1, "Cut": 0.5, "Straw": 1.3, "Cloth": 0.9, "Wood": 2.4}
BANDS = 8


def unit(v):
    v = np.asarray(v, float)
    return v / np.maximum(np.linalg.norm(v, axis=-1, keepdims=True), 1e-9)


def turn_z(angle):
    c, s = math.cos(angle), math.sin(angle)
    # Rows are where the axes go: a point is `p @ turn`.
    return np.array([[c, s, 0.0], [-s, c, 0.0], [0.0, 0.0, 1.0]])


def topology(drop):
    """The triangles of a box with its edges rounded off, 24 corners (three for each of the
    eight: the one of the face across X, Y and Z), without the faces that nobody sees."""
    triangles = []
    for a in range(3):
        b, d = (a + 1) % 3, (a + 2) % 3
        for side in (0, 1):
            if (a, side) in drop:
                continue
            base = side << a
            quad = [base, base | 1 << b, base | 1 << b | 1 << d, base | 1 << d]
            quad = [a * 8 + c for c in (quad if side else reversed(quad))]
            triangles += [(quad[0], quad[1], quad[2]), (quad[0], quad[2], quad[3])]
        for side_b in (0, 1):
            for side_d in (0, 1):
                if (b, side_b) in drop or (d, side_d) in drop:
                    continue
                low = side_b << b | side_d << d
                high = low | 1 << a
                quad = [b * 8 + low, d * 8 + low, d * 8 + high, b * 8 + high]
                if side_b != side_d:
                    quad.reverse()
                triangles += [(quad[0], quad[1], quad[2]), (quad[0], quad[2], quad[3])]
    for c in range(8):
        if any((a, c >> a & 1) in drop for a in range(3)):
            continue
        corner = (c, 8 + c, 16 + c)
        triangles.append(corner if bin(c).count("1") % 2 else corner[::-1])
    triangles = np.array(triangles)
    used = np.unique(triangles)
    remap = np.zeros(24, int)
    remap[used] = np.arange(len(used))
    return used, remap[triangles]


BIT = np.array([[c >> a & 1 for a in range(3)] for c in range(8)], bool)


def corners(low, high):
    """The eight corners of boxes, (n, 8, 3)."""
    low, high = np.atleast_2d(np.asarray(low, float)), np.atleast_2d(np.asarray(high, float))
    low, high = np.broadcast_arrays(low, high)
    return np.where(BIT[None], high[:, None], low[:, None])


class Frame:
    """A wall, a slope of a roof: its points are (outwards, along, up)."""

    def __init__(self, origin, out, up=(0, 0, 1)):
        out, up = unit(out), unit(up)
        self.origin, self.axes = np.asarray(origin, float), np.stack([out, np.cross(up, out), up])

    def at(self, points):
        return self.origin + np.asarray(points, float) @ self.axes


WORLD = Frame((0, 0, 0), (1, 0, 0))


class Model:
    def __init__(self, seed=0):
        self.rng = np.random.default_rng(seed)
        self.parts = {}
        self.solids = []

    def add(self, material, points, normals, uvs, tints, triangles):
        """One more piece of a material, `(n, 3)` arrays."""
        part = self.parts.setdefault(material, dict(count=0, points=[], normals=[], uvs=[], tints=[], triangles=[]))
        tints = np.broadcast_to(np.asarray(tints, float), (len(points), 3))
        for key, values in dict(points=points, normals=normals, uvs=uvs, tints=tints).items():
            part[key].append(np.asarray(values, np.float32))
        part["triangles"].append(np.asarray(triangles, np.uint32) + part["count"])
        part["count"] += len(points)

    def bricks(self, material, shape, frame=WORLD, chamfer=0.01, grain=1, tint=(1, 1, 1), vary=0.12, jitter=0.0, drop=()):
        """Boxes with rounded edges, by their corners in the frame. The grain of the wood runs
        along the axis `grain`; `vary` is how much their colours differ."""
        shape = np.asarray(shape, float).reshape(-1, 8, 3)
        n = len(shape)
        if not n:
            return
        if jitter:
            shape = shape + self.rng.uniform(-1, 1, shape.shape) * jitter
        points, normals, uvs = np.zeros((n, 24, 3)), np.zeros((n, 24, 3)), np.zeros((n, 24, 2))
        lengths = [np.linalg.norm(shape[:, 1 << a] - shape[:, 0], axis=1) for a in range(3)]
        rounded = np.minimum(np.broadcast_to(chamfer, n), 0.42 * np.minimum.reduce(lengths))[:, None]
        random = self.rng.uniform(0, 1, (n, 2))
        band = self.rng.integers(0, BANDS, n)
        size = TILING.get(material, 1.0)
        for a in range(3):
            b, d = (a + 1) % 3, (a + 2) % 3
            for side in (0, 1):
                base = side << a
                quad = [base, base | 1 << b, base | 1 << b | 1 << d, base | 1 << d]
                q = shape[:, quad]
                normal = unit(np.cross(q[:, 2] - q[:, 0], q[:, 3] - q[:, 1])) * (1 if side else -1)
                for c in quad:
                    to_b, to_d = unit(shape[:, c ^ 1 << b] - shape[:, c]), unit(shape[:, c ^ 1 << d] - shape[:, c])
                    points[:, a * 8 + c] = shape[:, c] + (to_b + to_d) * rounded
                    normals[:, a * 8 + c] = normal
                    at_b, at_d = lengths[b] * (c >> b & 1), lengths[d] * (c >> d & 1)
                    if material == "Wood" and a != grain:
                        along, across = (at_b, c >> d & 1) if b == grain else (at_d, c >> b & 1)
                        uv = np.stack([along / size + random[:, 0], (band + 0.06 + 0.88 * across) / BANDS], -1)
                    else:
                        uv = np.stack([at_b, at_d], -1) / size + random
                    uvs[:, a * 8 + c] = uv
        used, triangles = topology(frozenset(drop))
        tints = np.asarray(tint, float) * (1 + self.rng.uniform(-vary, vary, (n, 1))) * (1 + self.rng.uniform(-vary, vary, (n, 3)) * 0.18)
        count = len(used)
        self.add(
            material, frame.at(points[:, used].reshape(-1, 3)), (normals[:, used].reshape(-1, 3) @ frame.axes), uvs[:, used].reshape(-1, 2),
            np.repeat(np.clip(tints, 0, 1), count, 0), (triangles[None] + (np.arange(n) * count)[:, None, None]).reshape(-1, 3),
        )

    def box(self, material, low, high, frame=WORLD, **more):
        self.bricks(material, corners(low, high), frame, **more)

    def logs(self, material, start, end, radius, top=None, sides=10, caps="Cut", tint=(1, 1, 1), vary=0.12, frame=WORLD, cap_tint=(1, 1, 1)):
        """Round pieces from one point to another."""
        start, end = np.atleast_2d(np.asarray(start, float)), np.atleast_2d(np.asarray(end, float))
        n = len(start)
        radius = np.broadcast_to(np.asarray(radius, float), n)
        top = radius if top is None else np.broadcast_to(np.asarray(top, float), n)
        axis = unit(end - start)
        length = np.linalg.norm(end - start, axis=1)
        aside = unit(np.cross(axis, np.where(np.abs(axis[:, 2:]) < 0.9, [[0.0, 0.0, 1.0]], [[1.0, 0.0, 0.0]])))
        other = np.cross(axis, aside)
        angles = np.linspace(0, math.tau, sides + 1)
        phase = self.rng.uniform(0, math.tau, n)[:, None]
        cos, sin = np.cos(angles + phase)[..., None], np.sin(angles + phase)[..., None]
        ring = aside[:, None] * cos + other[:, None] * sin
        size = TILING.get(material, 1.0)
        around = np.maximum(1, np.round(math.tau * radius / size))[:, None]
        offset = self.rng.uniform(0, 1, (n, 1))
        points = np.concatenate([start[:, None] + ring * radius[:, None, None], end[:, None] + ring * top[:, None, None]], 1)
        u = np.broadcast_to(angles / math.tau, (n, sides + 1)) * around + offset
        uvs = np.stack([np.concatenate([u, u], 1), np.concatenate([offset.repeat(sides + 1, 1), (offset + length[:, None] / size).repeat(sides + 1, 1)], 1)], -1)
        i = np.arange(sides)
        quads = np.concatenate([np.stack([i, i + 1, i + sides + 2], -1), np.stack([i, i + sides + 2, i + sides + 1], -1)])
        tints = np.clip(np.asarray(tint, float) * (1 + self.rng.uniform(-vary, vary, (n, 1))), 0, 1)
        count = 2 * (sides + 1)
        each = lambda triangles, count: (np.asarray(triangles)[None] + (np.arange(n) * count)[:, None, None]).reshape(-1, 3)
        self.add(material, frame.at(points.reshape(-1, 3)), np.concatenate([ring, ring], 1).reshape(-1, 3) @ frame.axes, uvs.reshape(-1, 2), tints.repeat(count, 0), each(quads, count))
        if caps:
            flat = 0.5 + 0.48 * np.stack([np.cos(angles[:-1]), np.sin(angles[:-1])], -1)
            fan = np.stack([np.zeros(sides - 2, int), np.arange(1, sides - 1), np.arange(2, sides)], -1)
            for centre, wide, way in ((end, top, 1), (start, radius, -1)):
                points = centre[:, None] + ring[:, :-1] * wide[:, None, None]
                self.add(
                    caps, frame.at(points.reshape(-1, 3)), (axis * way).repeat(sides, 0) @ frame.axes, np.tile(flat, (n, 1)),
                    np.broadcast_to(cap_tint, (n * sides, 3)), each(fan if way > 0 else fan[:, ::-1], sides),
                )

    def lumps(self, material, centre, size, rough=0.1, rings=7, sides=12, tint=(1, 1, 1), vary=0.1, squash=0.0):
        """Soft round things: sacks, hay, bushes. `squash` flattens what is below."""
        for middle, half in zip(np.atleast_2d(np.asarray(centre, float)), np.atleast_2d(np.asarray(size, float))):
            v, a = np.linspace(0, math.pi, rings + 1)[:, None], np.linspace(0, math.tau, sides + 1)[None]
            bump = 1 + self.rng.uniform(-rough, rough, (rings + 1, sides + 1))
            bump[:, -1] = bump[:, 0]
            bump[0], bump[-1] = 1, 1
            ball = np.stack([np.sin(v) * np.cos(a), np.sin(v) * np.sin(a), np.broadcast_to(np.cos(v), (rings + 1, sides + 1))], -1)
            points = ball * bump[..., None]
            if squash:
                points[..., 2] = np.maximum(points[..., 2], -squash)
            points = middle + points * half
            along, down = np.roll(points[:, :-1], -1, 1) - np.roll(points[:, :-1], 1, 1), np.gradient(points[:, :-1], axis=0)
            normals = unit(np.cross(down, along))
            normals = np.concatenate([normals, normals[:, :1]], 1)
            normals[0], normals[-1] = (0, 0, 1), (0, 0, -1)
            uvs = np.stack([a.repeat(rings + 1, 0) / math.tau * 3, v.repeat(sides + 1, 1) / math.pi * 1.5], -1) * max(half) / TILING.get(material, 1.0)
            i, j = np.meshgrid(np.arange(rings), np.arange(sides), indexing="ij")
            p = lambda i, j: i * (sides + 1) + j
            triangles = np.concatenate([np.stack([p(i, j), p(i + 1, j), p(i + 1, j + 1)], -1).reshape(-1, 3), np.stack([p(i, j), p(i + 1, j + 1), p(i, j + 1)], -1).reshape(-1, 3)])
            color = np.clip(np.asarray(tint, float) * (1 + self.rng.uniform(-vary, vary)), 0, 1)
            self.add(material, points.reshape(-1, 3), normals.reshape(-1, 3), uvs.reshape(-1, 2), color, triangles)

    def cloth(self, material, grid, tint=(1, 1, 1), stripes=None):
        """A sheet through a grid of points (rows, columns, 3), seen from both sides."""
        grid = np.asarray(grid, float)
        rows, columns, _ = grid.shape
        normals = unit(np.cross(np.gradient(grid, axis=1), np.gradient(grid, axis=0)))
        u = np.cumsum(np.linalg.norm(np.diff(grid, axis=1, prepend=grid[:, :1]), axis=-1), 1)
        v = np.cumsum(np.linalg.norm(np.diff(grid, axis=0, prepend=grid[:1]), axis=-1), 0)
        uvs = np.stack([u, v], -1) / TILING["Cloth"]
        i, j = np.meshgrid(np.arange(rows - 1), np.arange(columns - 1), indexing="ij")
        p = lambda i, j: i * columns + j
        faces = np.stack([np.stack([p(i, j), p(i, j + 1), p(i + 1, j + 1)], -1), np.stack([p(i, j), p(i + 1, j + 1), p(i + 1, j)], -1)], 2).reshape(-1, 3)
        for way in (1, -1):
            points = grid + normals * 0.006 * way
            if stripes is None:
                self.add(material, points.reshape(-1, 3), way * normals.reshape(-1, 3), uvs.reshape(-1, 2), tint, faces[:, ::way])
                continue
            # Each column has its colour.
            for column in range(columns - 1):
                part = points[:, column:column + 2].reshape(-1, 3)
                k = np.arange(rows - 1)
                strip = np.concatenate([np.stack([2 * k, 2 * k + 1, 2 * k + 3], -1), np.stack([2 * k, 2 * k + 3, 2 * k + 2], -1)])
                self.add(material, part, way * normals[:, column:column + 2].reshape(-1, 3), uvs[:, column:column + 2].reshape(-1, 2), stripes[column % len(stripes)], strip[:, ::way])

    # What one bumps into.

    def solid(self, low, high, frame=WORLD):
        self.solids.append(("UBX", frame.at(corners(low, high)[0])))

    def solid_hull(self, points, frame=WORLD):
        self.solids.append(("UCX", frame.at(points)))

    def turned(self, angle):
        """The whole model turned around Z."""
        axes = turn_z(angle)
        for part in self.parts.values():
            part["points"] = [(p @ axes).astype(np.float32) for p in part["points"]]
            part["normals"] = [(p @ axes).astype(np.float32) for p in part["normals"]]
        self.solids = [(kind, points @ axes) for kind, points in self.solids]
        return self

    def bounds(self):
        points = np.concatenate([p for part in self.parts.values() for p in part["points"]])
        return points.min(0), points.max(0)

    def count(self):
        return sum(len(t) for part in self.parts.values() for t in part["triangles"])

    def write(self, path):
        blob, views, accessors, primitives, materials, images = bytearray(), [], [], [], [], []

        def accessor(values, kind, component, target):
            views.append(dict(buffer=0, byteOffset=len(blob), byteLength=values.nbytes, target=target))
            entry = dict(bufferView=len(views) - 1, componentType=component, count=values.size if kind == "SCALAR" else len(values), type=kind)
            if component == 5121:
                entry["normalized"] = True
            blob.extend(values.tobytes())
            blob.extend(b"\0" * (-len(blob) % 4))
            accessors.append(entry)
            return len(accessors) - 1

        def place(points):
            # To glTF's axes; it is a mirror, so the triangles turn the other way.
            points = np.asarray(points, np.float32)
            return np.stack([-points[:, 1], points[:, 2], points[:, 0]], -1).astype(np.float32)

        def positions(points):
            at = accessor(points, "VEC3", 5126, 34962)
            accessors[at].update(min=points.min(0).tolist(), max=points.max(0).tolist())
            return at

        def indices(triangles, count):
            flipped = np.asarray(triangles)[:, ::-1].reshape(-1)
            return accessor(flipped.astype(np.uint16), "SCALAR", 5123, 34963) if count < 65536 else accessor(flipped.astype(np.uint32), "SCALAR", 5125, 34963)

        for name, part in self.parts.items():
            data = MATERIALS[name]
            points, normals = place(np.concatenate(part["points"])), place(np.concatenate(part["normals"]))
            tints = np.concatenate(part["tints"])
            attributes = dict(POSITION=positions(points), NORMAL=accessor(normals, "VEC3", 5126, 34962))
            if "images" in data:
                attributes["TEXCOORD_0"] = accessor(np.concatenate(part["uvs"]), "VEC2", 5126, 34962)
            if (tints < 0.999).any():
                colors = np.concatenate([tints, np.ones((len(tints), 1), np.float32)], 1)
                attributes["COLOR_0"] = accessor((colors * 255).round().astype(np.uint8), "VEC4", 5121, 34962)
            surface = dict(baseColorFactor=[*data.get("color", (1.0, 1.0, 1.0)), 1.0], metallicFactor=data.get("metallic", 0.0), roughnessFactor=data["roughness"])
            material = dict(name=name, pbrMetallicRoughness=surface)
            for uri, into, key in zip(data.get("images", ()), (surface, material), ("baseColorTexture", "normalTexture")):
                if uri not in images:
                    images.append(uri)
                into[key] = dict(index=images.index(uri))
            if "emissive" in data:
                material["emissiveFactor"] = list(data["emissive"])
            materials.append(material)
            primitives.append(dict(attributes=attributes, indices=indices(np.concatenate(part["triangles"]), len(points)), material=len(materials) - 1))

        name = path.stem.replace("_", " ").title().replace(" ", "_")
        meshes, nodes = [dict(name=name, primitives=primitives)], [dict(name=name, mesh=0)]
        box = np.array([(q[0], q[i], q[i + 1]) for q in ((1, 3, 7, 5), (0, 4, 6, 2), (2, 6, 7, 3), (0, 1, 5, 4), (4, 5, 7, 6), (0, 2, 3, 1)) for i in (1, 2)])
        for number, (kind, points) in enumerate(self.solids, 1):
            points = place(points)
            triangles = box if len(points) == 8 else np.array([(0, i, i + 1) for i in range(1, len(points) - 1)])
            meshes.append(dict(name=f"{kind}_{name}_{number:02}", primitives=[dict(attributes=dict(POSITION=positions(points)), indices=indices(triangles, len(points)))]))
            nodes.append(dict(name=f"{kind}_{name}_{number:02}", mesh=len(meshes) - 1))
        document = dict(
            asset=dict(version="2.0", generator="OxideEngine tools/large_world/valley.py"),
            scene=0, scenes=[dict(nodes=list(range(len(nodes))))], nodes=nodes, meshes=meshes,
            materials=materials, accessors=accessors, bufferViews=views, buffers=[dict(byteLength=len(blob), uri=f"{path.stem}.bin")],
        )
        if images:
            document["images"] = [dict(uri=uri) for uri in images]
            document["samplers"] = [dict(magFilter=9729, minFilter=9987, wrapS=10497, wrapT=10497)]
            document["textures"] = [dict(source=i, sampler=0) for i in range(len(images))]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.with_suffix(".bin").write_bytes(bytes(blob))
        path.write_text(json.dumps(document, separators=(",", ":")) + "\n", encoding="utf-8", newline="\n")


# Walls and roofs.

HONEY, BROWN, GREY, DARK = (0.86, 0.62, 0.40), (0.60, 0.42, 0.28), (0.66, 0.62, 0.56), (0.36, 0.26, 0.19)
WHITE, CREAM = (0.93, 0.90, 0.84), (0.90, 0.80, 0.62)
GREEN, RED, BLUE = (0.20, 0.34, 0.22), (0.46, 0.12, 0.08), (0.20, 0.32, 0.44)


def pieces(rng, length, bottom, top, row, piece, openings=(), half=None):
    """Rows of pieces that cover a wall from `bottom` to `top`: (n, 8, 3) corners with the
    thickness still between 0 and 1. `half(h)` is half of the width there, for a gable."""
    half = half or (lambda _: length / 2)
    out, h = [], bottom
    while h < top - 0.03:
        high = min(h + rng.uniform(*row), top)
        s = -length / 2 - rng.uniform(0, piece[0])
        while s < length / 2:
            e = s + rng.uniform(*piece)
            spans = [(s, e)]
            for left, right, low, up in openings:
                if high > low + 0.03 and h < up - 0.03:
                    spans = [part for a, b in spans for part in ((a, min(b, left)), (max(a, right), b)) if part[1] - part[0] > 0.04]
            for a, b in spans:
                (a0, b0), (a1, b1) = (np.clip((a, b), -half(level), half(level)) for level in (h, high))
                if max(b0 - a0, b1 - a1) > 0.05:
                    out.append([[x, (b0 if y else a0) if not z else (b1 if y else a1), high if z else h] for z in (0, 1) for y in (0, 1) for x in (0, 1)])
            s = e
        h = high
    return np.array(out).reshape(-1, 8, 3)


def lining(m, frame, material, tint, length, bottom, top, openings=(), half=None, front=0.012, grain=None):
    """Behind small pieces, a surface that looks like them: from afar, where a piece is thinner
    than what can be seen, they sink into it and nobody sees where they were."""
    half = half or (lambda _: length / 2)
    levels = sorted({bottom, top, *(h for opening in openings for h in opening[2:] if bottom < h < top)})
    shape = []
    for h, high in zip(levels, levels[1:]):
        spans = [(-length / 2, length / 2)]
        for left, right, low, up in openings:
            if high > low + 0.01 and h < up - 0.01:
                spans = [part for a, b in spans for part in ((a, min(b, left)), (max(a, right), b)) if part[1] - part[0] > 0.02]
        for a, b in spans:
            ends = [np.clip((a, b), -max(half(level), 0.01), max(half(level), 0.01)) for level in (h, high)]
            shape.append([[front if x else front - 0.02, ends[z][y], high if z else h] for z in (0, 1) for y in (0, 1) for x in (0, 1)])
    more = {} if grain is None else {"grain": grain}
    m.bricks(material, np.array(shape, float), frame, chamfer=0.0, tint=tint, vary=0.0, drop=[(0, 0)], **more)


def darker(tint, by):
    return tuple(c * by for c in tint)


def clad(m, frame, style, length, bottom, top, openings=(), half=None, tint=None):
    """One wall: what it is made of, in front of its body."""
    rng = m.rng
    material, usual, by, along = {"stone": ("Stone", (0.80, 0.77, 0.72), 0.72, None), "planks": ("Wood", BROWN, 0.8, 1), "boards": ("Wood", GREY, 0.8, 2)}[style]
    lining(m, frame, material, darker(tint or usual, by), length, bottom, top, openings, half, grain=along)
    if style == "stone":
        shape = pieces(rng, length, bottom, top, (0.2, 0.36), (0.3, 0.75), openings, half)
        n = len(shape)
        out = rng.uniform(0.02, 0.075, n)[:, None]
        shape[..., 0] = np.where(shape[..., 0] > 0.5, out, -0.12)
        middle = shape.mean(1, keepdims=True)
        shape[..., 1:] = middle[..., 1:] + (shape[..., 1:] - middle[..., 1:]) * (1 - 0.012 / np.maximum(np.ptp(shape[..., 1:], 1), 0.05)[:, None])
        m.bricks("Stone", shape, frame, chamfer=rng.uniform(0.018, 0.04, n), tint=tint or (0.80, 0.77, 0.72), vary=0.22, jitter=0.012, drop=[(0, 0)])
    elif style == "planks":
        shape = pieces(rng, length, bottom, top, (0.17, 0.2), (2.2, 4.0), openings, half)
        shape[..., 0] = np.where(shape[..., 0] > 0.5, np.where(shape[..., 2] > shape[..., 2].mean(1, keepdims=True), 0.035, 0.06), -0.05)
        m.bricks("Wood", shape, frame, chamfer=0.008, grain=1, tint=tint or BROWN, vary=0.16, jitter=0.003, drop=[(0, 0)])
    elif style == "boards":
        # Upright, one beside the other.
        s, shape = -length / 2, []
        limit = half or (lambda _: length / 2)
        reach = lambda s: min(top, next((h for h in np.arange(top, bottom, -0.05) if limit(h) >= abs(s)), bottom))
        while s < length / 2 - 0.02:
            e = min(s + rng.uniform(0.16, 0.24), length / 2)
            spans = [(bottom, None)]
            for left, right, low, up in openings:
                if e > left + 0.02 and s < right - 0.02:
                    spans = [part for a, b in spans for part in ((a, low), (up, b)) if part[1] is None or part[1] - part[0] > 0.05]
            out = rng.uniform(0.03, 0.055)
            for a, b in spans:
                ends = [reach(s), reach(e)] if b is None else [b, b]
                if min(ends) - a > 0.05:
                    shape.append([[out if x else -0.05, e - 0.006 if y else s, ends[y] if z else a] for z in (0, 1) for y in (0, 1) for x in (0, 1)])
            s = e
        m.bricks("Wood", np.array(shape), frame, chamfer=0.008, grain=2, tint=tint or GREY, vary=0.18, drop=[(0, 0)])


def body(m, frame, length, bottom, top, openings=(), half=None, material="Plaster", tint=(0.42, 0.39, 0.35)):
    """What is behind the planks and the stones, or the wall itself when it is plastered."""
    if half is None:
        shape = pieces(np.random.default_rng(0), length, bottom, top, (top - bottom, top - bottom + 0.01), (length * 3, length * 3))
    else:
        shape = np.array([[[x, (1 if y else -1) * max(half(top if z else bottom), 0.01), top if z else bottom] for z in (0, 1) for y in (0, 1) for x in (0, 1)]], float)
    shape[..., 0] = np.where(shape[..., 0] > 0.5, 0.0, -0.3)
    m.bricks(material, shape, frame, chamfer=0.0, tint=tint, vary=0.0, drop=[(0, 0)])


def window(m, frame, s, h, w, high, color, shutters=True, flowers=False, deep=0.0, frame_tint=WHITE):
    """A window in a wall whose skin is `deep` in front of its body."""
    x = deep
    m.box("Glass", (x - 0.015, s - w / 2, h), (x + 0.005, s + w / 2, h + high), frame, chamfer=0.0, vary=0.0, drop=[(0, 0)])
    t = 0.07
    m.box("Wood", [(x - 0.02, s - w / 2 - t, h - t), (x - 0.02, s - w / 2 - t, h + high)], [(x + 0.06, s + w / 2 + t, h), (x + 0.06, s + w / 2 + t, h + high + t)], frame, tint=frame_tint, vary=0.04, drop=[(0, 0)])
    m.box("Wood", [(x - 0.02, s - w / 2 - t, h), (x - 0.02, s + w / 2, h)], [(x + 0.06, s - w / 2, h + high), (x + 0.06, s + w / 2 + t, h + high)], frame, tint=frame_tint, vary=0.04, grain=2, drop=[(0, 0)])
    m.box("Wood", (x, s - 0.022, h), (x + 0.035, s + 0.022, h + high), frame, tint=frame_tint, vary=0.04, grain=2, chamfer=0.005)
    m.box("Wood", (x, s - w / 2, h + high * 0.62), (x + 0.03, s + w / 2, h + high * 0.62 + 0.035), frame, tint=frame_tint, vary=0.04, chamfer=0.005)
    m.box("Wood", (x - 0.02, s - w / 2 - 0.13, h - t - 0.045), (x + 0.13, s + w / 2 + 0.13, h - t), frame, tint=frame_tint, vary=0.05)
    if shutters:
        wide = w / 2 + 0.02
        for way in (-1, 1):
            inner = s + way * (w / 2 + t + 0.01)
            edges = [sorted((inner + way * wide * k / 3, inner + way * wide * (k + 0.96) / 3)) for k in range(3)]
            m.box("Wood", [(x + 0.03, a, h - 0.04) for a, _ in edges], [(x + 0.055, b, h + high + 0.04) for _, b in edges], frame, tint=color, vary=0.08, grain=2, chamfer=0.006)
            low, up = min(edges[0][0], edges[2][0]) + 0.02, max(edges[0][1], edges[2][1]) - 0.02
            m.box("Wood", [(x + 0.055, low, h + high * k) for k in (0.12, 0.8)], [(x + 0.08, up, h + high * k + 0.08) for k in (0.12, 0.8)], frame, tint=color, vary=0.06, chamfer=0.006)
    if flowers:
        m.box("Wood", (x + 0.06, s - w / 2, h - 0.28), (x + 0.26, s + w / 2, h - 0.08), frame, tint=DARK)
        n = 70
        at = np.stack([m.rng.uniform(x + 0.05, x + 0.32, n), m.rng.uniform(s - w / 2, s + w / 2, n), h - 0.05 + m.rng.uniform(-0.1, 0.14, n)], -1)
        size = m.rng.uniform(0.018, 0.036, (n, 3))
        petals = m.rng.random(n) < 0.42
        shape = corners(at - size, at + size)
        m.bricks("Leaves", shape[~petals], frame, chamfer=0.01, tint=(0.09, 0.2, 0.05), vary=0.3, jitter=0.02)
        m.bricks("Leaves", shape[petals], frame, chamfer=0.01, tint=[(0.62, 0.03, 0.05), (0.7, 0.2, 0.3), (0.75, 0.68, 0.6)][m.rng.integers(3)], vary=0.2, jitter=0.014)


def door(m, frame, s, w, high, color, deep=0.0, double=False, step=True):
    x = deep
    count = max(4, round(w / 0.19))
    edges = np.linspace(s - w / 2, s + w / 2, count + 1)
    m.box("Wood", [(x - 0.04, a, 0.0) for a in edges[:-1]], [(x + 0.015, b - 0.006, high) for b in edges[1:]], frame, tint=color, vary=0.12, grain=2, chamfer=0.006)
    m.box("Wood", [(x, s - w / 2, high * k) for k in (0.14, 0.78)], [(x + 0.04, s + w / 2, high * k + 0.11) for k in (0.14, 0.78)], frame, tint=color, vary=0.08)
    m.box("Wood", [(x - 0.04, s - w / 2 - 0.12, 0.0), (x - 0.04, s + w / 2, 0.0)], [(x + 0.08, s - w / 2, high + 0.12), (x + 0.08, s + w / 2 + 0.12, high + 0.12)], frame, tint=DARK, grain=2)
    m.box("Wood", (x - 0.04, s - w / 2, high), (x + 0.08, s + w / 2, high + 0.12), frame, tint=DARK)
    for way in (-1, 1) if double else (1,):
        m.box("Iron", (x + 0.04, s + way * (0.07 if double else w / 2 - 0.12) - 0.015, high * 0.45), (x + 0.075, s + way * (0.07 if double else w / 2 - 0.12) + 0.015, high * 0.45 + 0.18), frame, chamfer=0.006)
        m.box("Iron", [(x + 0.04, s + way * w / 2 - (0.5 if way > 0 else 0), high * k) for k in (0.17, 0.81)], [(x + 0.05, s + way * w / 2 + (0.5 if way < 0 else 0), high * k + 0.05) for k in (0.17, 0.81)], frame, chamfer=0.003)
    if step:
        m.box("Stone", (x, s - w / 2 - 0.25, -0.35), (x + 0.75, s + w / 2 + 0.25, 0.0), frame, chamfer=0.03, jitter=0.02, tint=(0.8, 0.78, 0.74))


def slope(m, frame, width, length, style, half=None, tint=None, exposure=None):
    """One side of a roof: the frame looks out of it, from the middle of its lower edge up."""
    rng = m.rng
    exposure = exposure or (0.3 if style == "shingles" else 0.36)
    half = half or (lambda _: width / 2)
    shape = pieces(rng, width, 0.0, length, (exposure, exposure), (0.16, 0.34) if style == "shingles" else (0.3, 0.52), half=half)
    if len(shape):
        n = len(shape)
        up = shape[..., 2] > shape[..., 2].mean(1, keepdims=True)
        thick, lift = rng.uniform(0.018, 0.03, n)[:, None], rng.uniform(0.03, 0.055, n)[:, None]
        outside = shape[..., 0] > 0.5
        shape[..., 0] = np.where(up, 0.0, lift) + np.where(outside, thick, 0.0)
        # Each one covers the start of the row above, and no two end at the same height.
        shape[..., 2] += np.where(up, exposure * 0.3, rng.uniform(-0.035, 0.02, n)[:, None])
        middle = shape[..., 1].mean(1, keepdims=True)
        shape[..., 1] = middle + (shape[..., 1] - middle) * 0.975
        material, usual, along = ("Wood", GREY, 2) if style == "shingles" else ("Stone", (0.42, 0.43, 0.46), None)
        lining(m, frame, material, darker(tint or usual, 0.85), width, 0.0, length - 0.02, (), half, front=-0.001, grain=along)
        if style == "shingles":
            m.bricks("Wood", shape, frame, chamfer=0.006, grain=2, tint=tint or GREY, vary=0.24, drop=[(0, 0), (2, 1)])
        else:
            m.bricks("Stone", shape, frame, chamfer=0.008, tint=tint or (0.42, 0.43, 0.46), vary=0.22, jitter=0.006, drop=[(0, 0), (2, 1)])


def gable_roof(m, length, width, base, pitch, style, eave=0.8, over=0.9, tint=None, beams=BROWN, stones=False):
    """A roof with its ridge along X, on walls `width` apart that end at `base`. Returns the
    height of the ridge."""
    rng, c, s = m.rng, math.cos(pitch), math.sin(pitch)
    ridge = base + width / 2 * math.tan(pitch) + 0.18
    side = (width / 2 + eave) / c
    long = length + 2 * over
    for way in (-1, 1):
        low = (0.0, way * (width / 2 + eave), ridge - side * s)
        frame = Frame(low, (0, way * s, c), (0, -way * c, s))
        m.box("Wood", (-0.07, -long / 2, 0.0), (-0.012, long / 2, side), frame, tint=beams, vary=0.0, chamfer=0.005)
        slope(m, frame, long, side - 0.05, style, tint=tint)
        count = max(3, round(length / 0.95))
        at = np.linspace(-length / 2 + 0.1, length / 2 - 0.1, count)
        m.box("Wood", [(-0.22, a - 0.06, 0.12) for a in at], [(-0.07, a + 0.06, eave / c + 0.35) for a in at], frame, tint=beams, grain=2)
        # Boards along the ends.
        for end in (-1, 1):
            a = sorted((end * long / 2, end * (long / 2 + 0.05)))
            m.box("Wood", (-0.2, a[0], -0.05), (0.09, a[1], side + 0.03), frame, tint=beams, grain=2)
            purlins = [0.35 * side, side - 0.12] if way > 0 else [0.35 * side]
            m.box("Wood", [(-0.27, min(end * length / 2, end * (long / 2 - 0.05)), p - 0.09) for p in purlins], [(-0.07, max(end * length / 2, end * (long / 2 - 0.05)), p + 0.09) for p in purlins], frame, tint=beams)
        if stones:
            n = int(long * 1.1)
            at = np.stack([np.full(n, 0.12), rng.uniform(-long / 2 + 0.3, long / 2 - 0.3, n), rng.choice([0.55, side * 0.5, side - 0.7], n)], -1)
            size = rng.uniform(0.09, 0.17, (n, 3)) * (0.7, 1, 1)
            m.bricks("Stone", corners(at - size, at + size), frame, chamfer=0.05, jitter=0.03, tint=(0.78, 0.76, 0.72), vary=0.2)
    count = int(long / 1.2)
    edges = np.linspace(-long / 2, long / 2, count + 1)
    for way in (-1, 1):
        frame = Frame((0, 0, ridge + 0.055), (0, way * s, c), (0, -way * c, s))
        # Along X, by the numbers of the frame.
        m.box("Wood", [(0.0, a, -0.24) for a in edges[:-1]], [(0.03, b - 0.01, 0.02) for b in edges[1:]], frame, tint=tint if style == "shingles" and tint else GREY, vary=0.15)
    return ridge


def chimney(m, x, y, bottom, top, size=0.7):
    for side in range(4):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        clad(m, Frame(np.array([x, y, 0]) + out * (size / 2 - 0.03), out), "stone", size, bottom, top)
    m.box("Stone", (x - size / 2 - 0.08, y - size / 2 - 0.08, top), (x + size / 2 + 0.08, y + size / 2 + 0.08, top + 0.1), chamfer=0.02, jitter=0.01, tint=(0.7, 0.68, 0.66))
    m.box("Ash", (x - size / 4, y - size / 4, top + 0.09), (x + size / 4, y + size / 4, top + 0.11), vary=0.0, chamfer=0.0)
    m.box("Stone", [(x - size / 2, y - 0.05, top + 0.1), (x + size / 2 - 0.12, y - 0.05, top + 0.1)], [(x - size / 2 + 0.12, y + 0.05, top + 0.36), (x + size / 2, y + 0.05, top + 0.36)], chamfer=0.01)
    m.box("Stone", (x - size / 2 - 0.05, y - size / 2 - 0.02, top + 0.36), (x + size / 2 + 0.05, y + size / 2 + 0.02, top + 0.43), chamfer=0.02, tint=(0.6, 0.58, 0.56))


def balcony(m, frame, length, h, deep, color):
    count = max(4, int(deep / 0.2))
    edges = np.linspace(0.02, deep, count + 1)
    m.box("Wood", [(a, -length / 2, h - 0.05) for a in edges[:-1]], [(b - 0.008, length / 2, h) for b in edges[1:]], frame, tint=color)
    beams = np.linspace(-length / 2 + 0.15, length / 2 - 0.15, max(3, round(length / 1.6)))
    m.box("Wood", [(-0.05, b - 0.07, h - 0.22) for b in beams], [(deep + 0.05, b + 0.07, h - 0.05) for b in beams], frame, tint=color, grain=0)
    rail = 0.98
    ends = [(deep - 0.06, -length / 2, length / 2, None)]
    m.box("Wood", [(deep - 0.08, b - 0.05, h) for b in beams], [(deep + 0.02, b + 0.05, h + rail) for b in beams], frame, tint=color, grain=2)
    for x, a, b, _ in ends:
        m.box("Wood", [(x - 0.04, a, h + rail), (x - 0.005, a, h + 0.1)], [(x + 0.1, b, h + rail + 0.05), (x + 0.035, b, h + 0.16)], frame, tint=color)
    at = np.arange(-length / 2 + 0.08, length / 2 - 0.02, 0.165)
    m.box("Wood", [(deep - 0.045, a - 0.062, h + 0.08) for a in at], [(deep - 0.02, a + 0.062, h + rail) for a in at], frame, tint=color, grain=2, vary=0.16, chamfer=0.006)
    for way in (-1, 1):
        a = way * (length / 2 - 0.03)
        m.box("Wood", (0.0, a - 0.05, h + rail), (deep, a + 0.05, h + rail + 0.05), frame, tint=color, grain=0)
        xs = np.arange(0.12, deep - 0.08, 0.165)
        m.box("Wood", [(x - 0.06, a - 0.012, h + 0.04) for x in xs], [(x + 0.06, a + 0.012, h + rail) for x in xs], frame, tint=color, grain=2, vary=0.16, chamfer=0.006)


def house(seed, length, width, floors=2, ground="stone", upper="planks", pitch=0.44, front=0, wood=BROWN, plaster=WHITE, shutter=GREEN, roof="shingles", with_balcony=True, stones=False):
    """A house with its ridge along X; `front` is the side with the door: 0 the gable, 1 the eaves."""
    m = Model(seed)
    rng = m.rng
    storey, sill = [2.55, 2.4, 2.3], 0.95
    walls = [(length, width), (width, length), (length, width), (width, length)]
    base = sum(storey[:floors])
    under = -1.6
    for side, (away, long) in enumerate(walls):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        h = 0.0
        for floor in range(floors):
            style = ground if floor == 0 else upper
            top = h + storey[floor]
            frame = Frame(out * (away / 2 + (0.06 if floor and style != "plaster" else 0.0)), out)
            deep = dict(stone=0.05, planks=0.05, boards=0.05, plaster=0.0)[style]
            count = max(1, int((long - 0.8) / 2.3))
            at = np.linspace(-long / 2, long / 2, count * 2 + 1)[1::2]
            is_front = side == front
            doors = at[len(at) // 2] if is_front and floor == 0 else None
            openings, windows = [], []
            for s in at:
                if doors is not None and s == doors:
                    openings.append((s - 0.62, s + 0.62, 0.0, 2.17))
                elif side == (front + 2) % 4 and rng.random() < 0.45 or floor == 0 and rng.random() < 0.2:
                    continue
                elif floor == 1 and is_front and with_balcony and abs(s) < 0.6:
                    openings.append((s - 0.57, s + 0.57, h, h + 2.12))
                    windows.append((s, h, None))
                else:
                    w, high = (0.85, 1.05) if style != "stone" else (0.72, 0.9)
                    openings.append((s - w / 2 - 0.05, s + w / 2 + 0.05, h + sill - 0.05, h + sill + high + 0.05))
                    windows.append((s, h + sill, (w, high)))
            tint = plaster if style == "plaster" else (0.40, 0.37, 0.33) if style == "stone" else DARK
            body(m, frame, long, under if floor == 0 else h, top, tint=tint)
            if style != "plaster":
                clad(m, frame, style, long, h - (0.7 if floor == 0 else 0.0), top, openings, tint=None if style == "stone" else wood)
            if style == "plaster":
                clad(m, frame, "stone", long, -0.7, 0.45, [o for o in openings if o[2] < 0.1])
            for s, low, size in windows:
                if size is None:
                    m_frame = Frame(frame.at((0, s, low)), out)
                    door(m, m_frame, 0.0, 1.0, 2.0, wood, deep, step=False)
                else:
                    window(m, frame, s, low, *size, shutter, shutters=style != "stone" or rng.random() < 0.7, flowers=is_front and (floor == 1 or rng.random() < 0.4), deep=deep, frame_tint=WHITE if style != "planks" else HONEY)
            if doors is not None:
                door(m, Frame(frame.at((0, doors, 0)), out), 0.0, 1.05, 2.1, wood if upper == "planks" else shutter, deep)
            if floor and style in ("planks", "boards"):
                m.box("Wood", (-0.1, -long / 2 - 0.08, h - 0.12), (0.1, long / 2 + 0.08, h + 0.08), frame, tint=wood)
            if style == "planks":
                m.box("Wood", [(-0.1, e - 0.1, h) for e in (-long / 2, long / 2)], [(0.09, e + 0.1, top) for e in (-long / 2, long / 2)], frame, tint=wood, grain=2)
            h = top
        if side % 2 == 0:
            # The gable.
            ridge = base + width / 2 * math.tan(pitch)
            half = lambda level: max((ridge - level) / math.tan(pitch), 0.0)
            style = "boards" if upper != "planks" else "planks"
            frame = Frame(out * (away / 2 + 0.06), out)
            body(m, frame, long, base, ridge, half=half, tint=DARK)
            opening = [(-0.4, 0.4, base + 0.5, base + 1.35)] if ridge - base > 2.0 else []
            clad(m, frame, style, long, base, ridge - 0.02, opening, half=half, tint=wood)
            if opening:
                window(m, frame, 0.0, base + 0.55, 0.68, 0.75, shutter, shutters=False, deep=0.05, frame_tint=HONEY)
    ridge = gable_roof(m, length, width, base, pitch, roof, beams=wood, stones=stones)
    chimney(m, length * rng.uniform(-0.3, 0.1), width * 0.18 * rng.choice([-1, 1]), base + 0.4, ridge + 0.55)
    if with_balcony and floors > 1:
        away, long = walls[front]
        out = np.array([1.0, 0, 0]) @ turn_z(front * math.pi / 2)
        balcony(m, Frame(out * (away / 2 + 0.06), out), long - 0.3, storey[0] + 0.02, 1.0, wood)
    m.solid((-length / 2 - 0.08, -width / 2 - 0.08, under), (length / 2 + 0.08, width / 2 + 0.08, base))
    solid_roof(m, length + 1.8, width + 1.6, base, pitch, ridge, width)
    return m.turned(-front * math.pi / 2)


def solid_roof(m, length, width, base, pitch, ridge, walls):
    low = ridge - width / 2 * math.tan(pitch)
    m.solid_hull([(x, y, z) for x in (-length / 2, length / 2) for y, z in ((-width / 2, low), (width / 2, low), (0.0, ridge + 0.1), (0.0, low + 0.4))])


def barn(seed, length, width, wood=GREY, roof="shingles"):
    m = Model(seed)
    rng, high, foot, pitch = m.rng, 4.2, 1.1, 0.5
    for side, (away, long) in enumerate([(length, width), (width, length), (length, width), (width, length)]):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        frame = Frame(out * away / 2, out)
        openings = [(-1.65, 1.65, 0.0, 3.1)] if side == 0 else [(s - 0.35, s + 0.35, 2.4, 3.1) for s in (-long / 4, long / 4)] if side % 2 else []
        body(m, frame, long, -1.6, high, tint=DARK)
        clad(m, frame, "stone", long, -0.7, foot, openings)
        clad(m, Frame(out * (away / 2 + 0.04), out), "boards", long, foot, high, openings, tint=wood)
        if side == 0:
            for way in (-1, 1):
                door(m, Frame(frame.at((0.04, way * 0.79, 0)), out), 0.0, 1.5, 3.0, wood, 0.03, step=False)
            m.box("Wood", (0.0, -1.8, 3.12), (0.12, 1.8, 3.34), frame, tint=DARK)
        for _, right, low, _ in openings if side % 2 else []:
            window(m, frame, right - 0.35, low + 0.04, 0.6, 0.62, wood, shutters=False, deep=0.06, frame_tint=wood)
        if side % 2 == 0:
            ridge = high + width / 2 * math.tan(pitch)
            half = lambda level: max((ridge - level) / math.tan(pitch), 0.0)
            frame = Frame(out * (away / 2 + 0.05), out)
            body(m, frame, long, high, ridge, half=half, tint=DARK)
            clad(m, frame, "boards", long, high, ridge - 0.02, [(-0.6, 0.6, high + 0.35, high + 1.5)], half=half, tint=wood)
            door(m, Frame(frame.at((0.0, 0.0, high + 0.4)), out), 0.0, 1.1, 1.05, wood, 0.05, step=False)
    ridge = gable_roof(m, length, width, high, pitch, roof, eave=0.9, over=1.0, beams=wood)
    m.solid((-length / 2 - 0.08, -width / 2 - 0.08, -1.6), (length / 2 + 0.08, width / 2 + 0.08, high))
    solid_roof(m, length + 2.0, width + 1.8, high, pitch, ridge, width)
    return m


def cabin(seed, length=5.6, width=4.6):
    """Logs, one over the other."""
    m = Model(seed)
    rng, r, high, pitch = m.rng, 0.14, 2.45, 0.56
    rows = int(high / (2 * r * 0.93))
    z = lambda k: 0.18 + r + k * 2 * r * 0.93
    for side, (away, long) in enumerate([(length, width), (width, length), (length, width), (width, length)]):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        frame = Frame(out * away / 2, out)
        opening = (-0.55, 0.55, 0.0, 2.05) if side == 0 else (-0.42, 0.42, 1.0, 1.75) if side in (1, 3) else None
        start, end = [], []
        for k in range(rows):
            h = z(k) + (r * 0.93 if side % 2 else 0)
            reach = long / 2 + rng.uniform(0.2, 0.32)
            spans = [(-reach, reach)]
            if opening and h + r > opening[2] and h - r < opening[3]:
                spans = [(-reach, opening[0]), (opening[1], reach)]
            for a, b in spans:
                start.append((0, a, h))
                end.append((0, b, h))
        m.logs("Bark", start, end, rng.uniform(r * 0.95, r * 1.06, len(start)), sides=12, frame=frame, tint=(0.95, 0.85, 0.75), vary=0.18)
        m.box("Wood", (-0.16, -long / 2, -0.2), (-0.02, long / 2, high + 0.2), frame, tint=DARK, vary=0.0, chamfer=0.0)
        if side == 0:
            door(m, frame, 0.0, 1.0, 1.95, BROWN, 0.02)
        elif opening:
            window(m, frame, 0.0, 1.05, 0.72, 0.62, BROWN, shutters=True, deep=0.02, frame_tint=HONEY)
        clad(m, Frame(out * (away / 2 + 0.06), out), "stone", long + 0.2, -0.6, 0.2)
        if side % 2 == 0:
            base, ridge = high, high + width / 2 * math.tan(pitch)
            half = lambda level: max((ridge - level) / math.tan(pitch), 0.0)
            body(m, frame, long, base, ridge, half=half, tint=DARK)
            clad(m, frame, "boards", long, base, ridge - 0.02, half=half, tint=BROWN)
    ridge = gable_roof(m, length, width, high, pitch, "shingles", eave=0.6, over=0.8, beams=BROWN, stones=True)
    chimney(m, -length * 0.2, width * 0.2, high, ridge + 0.5, 0.62)
    m.solid((-length / 2 - r, -width / 2 - r, -1.0), (length / 2 + r, width / 2 + r, high))
    solid_roof(m, length + 1.6, width + 1.2, high, pitch, ridge, width)
    return m


def chapel(seed=0):
    m = Model(seed)
    length, width, high, pitch = 9.5, 6.2, 4.4, 0.75
    for side, (away, long) in enumerate([(length, width), (width, length), (length, width), (width, length)]):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        frame = Frame(out * away / 2, out)
        body(m, frame, long, -1.6, high, tint=WHITE)
        clad(m, frame, "stone", long + 0.1, -0.7, 0.5, [(-0.9, 0.9, -1.0, 1.0)] if side == 0 else [])
        if side % 2:
            for s in (-3.0, 0.0, 3.0):
                window(m, frame, s, 1.5, 0.7, 1.9, GREEN, shutters=False, deep=0.0, frame_tint=(0.7, 0.68, 0.64))
        else:
            ridge = high + width / 2 * math.tan(pitch)
            half = lambda level: max((ridge - level) / math.tan(pitch), 0.0)
            body(m, frame, long, high, ridge, half=half, tint=WHITE)
    gable_roof(m, length, width, high, pitch, "slate", eave=0.45, over=0.3, beams=DARK)
    # The tower, in front.
    wide, top, x = 3.0, 10.2, length / 2 + 0.9
    for side in range(4):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        frame = Frame(np.array([x, 0, 0]) + out * wide / 2, out)
        body(m, frame, wide, -1.6, top, tint=WHITE)
        clad(m, frame, "stone", wide + 0.1, -0.7, 0.6, [(-0.75, 0.75, -1.0, 1.0)] if side == 0 else [])
        # Stones at the corners, long and short.
        n = int(top / 0.36)
        rise = np.arange(n) * 0.36 + 0.6
        for way in (-1, 1):
            reach = np.where(np.arange(n) % 2 == (side % 2), 0.5, 0.26)
            a, b = np.where(way > 0, wide / 2 - reach, -wide / 2 - 0.04), np.where(way > 0, wide / 2 + 0.04, -wide / 2 + reach)
            keep = rise < top - 0.3
            m.box("Stone", np.stack([np.full(n, -0.05), a, rise + 0.01], -1)[keep], np.stack([np.full(n, 0.045), b, rise + 0.35], -1)[keep], frame, chamfer=0.02, jitter=0.006, tint=(0.82, 0.79, 0.74), vary=0.14)
        # The openings of the bells.
        m.box("Ash", (-0.02, -0.5, 7.6), (0.012, 0.5, 9.3), frame, chamfer=0.0, vary=0.0)
        slats = np.arange(7.65, 9.25, 0.17)
        m.bricks("Wood", np.array([[[0.02 + (0.1 if x else 0.0), 0.5 if y else -0.5, h + (0.12 if not x else 0.0) + (0.025 if z else 0.0)] for z in (0, 1) for y in (0, 1) for x in (0, 1)] for h in slats]), frame, tint=GREY, chamfer=0.004)
        m.box("Stone", [(-0.02, -0.72, 7.4), (-0.02, 0.5, 7.4), (-0.02, -0.72, 9.3)], [(0.14, -0.5, 9.3), (0.14, 0.72, 9.3), (0.14, 0.72, 9.55)], frame, chamfer=0.02, tint=(0.8, 0.78, 0.74))
        m.box("Stone", (-0.05, -wide / 2 - 0.2, top - 0.12), (0.2, wide / 2 + 0.2, top + 0.1), frame, chamfer=0.04, tint=(0.8, 0.78, 0.74))
        # The steep roof of the tower: four triangles.
        reach, rise_ = wide / 2 + 0.35, 5.2
        long = math.hypot(reach, rise_)
        lean = Frame(np.array([x, 0, top + 0.08]) + out * reach, out * rise_ + np.array([0, 0, reach]), np.array([0, 0, rise_]) - out * reach)
        half = lambda level: max(reach * (1 - level / long), 0.0)
        body(m, lean, 2 * reach, 0.0, long, half=half, material="Wood", tint=DARK)
        slope(m, lean, 2 * reach, long - 0.1, "slate", half=half, exposure=0.3)
    door(m, Frame((x + wide / 2, 0, 0), (1, 0, 0)), 0.0, 1.3, 2.4, BROWN, 0.02, double=True)
    window(m, Frame((x + wide / 2, 0, 0), (1, 0, 0)), 0.0, 4.6, 0.6, 1.2, GREEN, shutters=False, frame_tint=(0.7, 0.68, 0.64))
    m.box("Iron", [(x - 0.03, -0.03, top + 5.2), (x - 0.025, -0.35, top + 6.1)], [(x + 0.03, 0.03, top + 6.6), (x + 0.025, 0.35, top + 6.16)], chamfer=0.006)
    m.solid((-length / 2, -width / 2, -1.6), (length / 2, width / 2, high))
    m.solid((x - wide / 2, -wide / 2, -1.6), (x + wide / 2, wide / 2, top))
    solid_roof(m, length + 0.6, width + 0.9, high, pitch, high + width / 2 * math.tan(pitch) + 0.18, width)
    return m


def watchtower(seed=0):
    m = Model(seed)
    high, foot, head = 7.0, 1.9, 1.35
    ends = [(sx, sy) for sx in (-1, 1) for sy in (-1, 1)]
    m.logs("Bark", [(foot * x, foot * y, -0.8) for x, y in ends], [(head * x, head * y, high + 2.3) for x, y in ends], 0.15, 0.11, 12)
    at = lambda h: foot + (head - foot) * (h + 0.8) / (high + 3.1)
    start, end = [], []
    for low, up in ((0.4, 3.4), (3.4, 6.6)):
        for side in range(4):
            turn = turn_z(side * math.pi / 2)
            for way in (-1, 1):
                start.append(np.array([at(low), way * at(low), low]) @ turn)
                end.append(np.array([at(up), -way * at(up), up]) @ turn)
            start.append(np.array([at(up), -at(up), up]) @ turn)
            end.append(np.array([at(up), at(up), up]) @ turn)
    m.logs("Bark", start, end, 0.07, sides=8)
    deck = head + 0.65
    edges = np.linspace(-deck, deck, 17)
    m.box("Wood", [(-deck, a, high - 0.06) for a in edges[:-1]], [(deck, b - 0.012, high) for b in edges[1:]], grain=0, tint=GREY)
    m.box("Wood", [(a - 0.07, -deck, high - 0.24) for a in (-1.3, 0, 1.3)], [(a + 0.07, deck, high - 0.06) for a in (-1.3, 0, 1.3)], tint=GREY)
    for side in range(4):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        frame = Frame(out * deck, out)
        gap = 0.45 if side == 0 else 0.0
        for a, b in ((-deck, -gap), (gap, deck)) if gap else ((-deck, deck),):
            m.box("Wood", [(-0.08, a, high + h) for h in (0.95, 0.5)], [(-0.02, b, high + h + 0.09) for h in (0.95, 0.5)], frame, tint=GREY)
        posts = [-deck + 0.05, -gap - 0.05, gap + 0.05, deck - 0.05] if gap else [-deck + 0.05, 0, deck - 0.05]
        m.box("Wood", [(-0.12, p - 0.05, high) for p in posts], [(-0.02, p + 0.05, high + 1.04) for p in posts], frame, tint=GREY, grain=2)
        m.solid((-0.14, -deck, high) if not gap else (-0.14, gap, high), (0.0, deck, high + 1.05), frame)
        reach, rise = deck + 0.35, 1.5
        long = math.hypot(reach, rise)
        lean = Frame(np.array([0, 0, high + 2.25]) + out * reach, out * rise + np.array([0, 0, reach]), np.array([0, 0, rise]) - out * reach)
        half = lambda level: max(reach * (1 - level / long), 0.0)
        body(m, lean, 2 * reach, 0.0, long, half=half, material="Wood", tint=BROWN)
        slope(m, lean, 2 * reach, long - 0.1, "shingles", half=half)
    # The ladder.
    rungs = np.arange(0.2, high + 0.2, 0.3)
    foot_x = deck + 1.5
    x = lambda h: foot_x + (deck + 0.05 - foot_x) * h / high
    m.logs("Bark", [(x(-0.2), s, -0.2) for s in (-0.27, 0.27)], [(x(high + 0.9), s, high + 0.9) for s in (-0.27, 0.27)], 0.045, sides=8)
    m.logs("Bark", [(x(h), -0.27, h) for h in rungs], [(x(h), 0.27, h) for h in rungs], 0.028, sides=6)
    for sx, sy in ends:
        m.solid((sx * 1.7 - 0.25, sy * 1.7 - 0.25, -0.8), (sx * 1.7 + 0.25, sy * 1.7 + 0.25, high))
    m.solid((-deck, -deck, high - 0.24), (deck, deck, high))
    return m


# Old stones.


def broken_wall(m, frame, length, profile, thick=0.65, openings=()):
    """A wall of big stones whose top is where `profile(s)` says."""
    for way in (-1, 1):
        shape = pieces(m.rng, length, -0.6, 9.0, (0.26, 0.42), (0.35, 0.9), openings)
        middle = shape.mean(1)
        keep = middle[:, 2] + m.rng.uniform(-0.12, 0.12, len(shape)) < np.array([profile(s) for s in middle[:, 1]])
        shape = shape[keep]
        n = len(shape)
        rim = thick / 2 + m.rng.uniform(-0.04, 0.05, n)[:, None]
        shape[..., 0] = np.where(shape[..., 0] > 0.5, rim if way > 0 else 0.02, -0.02 if way > 0 else -rim)
        shape[..., 1:] = shape.mean(1, keepdims=True)[..., 1:] + (shape[..., 1:] - shape.mean(1, keepdims=True)[..., 1:]) * 0.975
        m.bricks("Stone", shape, frame, chamfer=m.rng.uniform(0.03, 0.06, n), jitter=0.02, tint=(0.74, 0.73, 0.66), vary=0.24)


def rubble(m, count, centre, spread, size=(0.12, 0.42)):
    rng = m.rng
    at = np.stack([rng.normal(0, 1, count) * spread[0], rng.normal(0, 1, count) * spread[1], np.zeros(count)], -1) + centre
    half = rng.uniform(*size, (count, 3)) * (0.7, 0.55, 0.4)
    at[:, 2] += half[:, 2] * rng.uniform(0.2, 0.9, count)
    shape = corners(-half, half)
    for i in range(count):
        axes = turn_z(rng.uniform(0, math.tau))
        tip = rng.uniform(-0.35, 0.35)
        lean = np.array([[math.cos(tip), 0, math.sin(tip)], [0, 1, 0], [-math.sin(tip), 0, math.cos(tip)]])
        shape[i] = shape[i] @ lean @ axes + at[i]
    m.bricks("Stone", shape, chamfer=0.05, jitter=0.03, tint=(0.74, 0.73, 0.66), vary=0.24)


def ruin(kind, seed):
    m = Model(seed)
    rng = m.rng
    bumps = rng.uniform(-0.5, 0.5, 40)
    wave = lambda s, k=0: bumps[int(s * 1.7 + 20 + k) % 40]
    if kind == "wall":
        profile = lambda s: 2.6 - 0.32 * abs(s) + wave(s)
        broken_wall(m, WORLD, 6.4, profile)
        rubble(m, 26, (0.3, 1.5, 0), (0.9, 1.7))
        m.solid((-0.35, -3.2, -0.6), (0.35, 3.2, 1.6))
    elif kind == "window":
        profile = lambda s: 4.3 - 0.5 * abs(s + 0.6) + wave(s, 7)
        broken_wall(m, WORLD, 5.6, profile, openings=[(-1.0, 0.15, 1.3, 2.9)])
        m.box("Stone", [(-0.36, -1.25, 2.9), (-0.42, -1.2, 1.12)], [(0.36, 0.4, 3.22), (0.42, 0.35, 1.32)], chamfer=0.05, jitter=0.02, tint=(0.8, 0.78, 0.72))
        rubble(m, 22, (0.8, 1.6, 0), (0.7, 1.2))
        m.solid((-0.35, -2.8, -0.6), (0.35, 2.8, 1.3))
        m.solid((-0.35, -2.4, 1.3), (0.35, -1.0, 3.6))
        m.solid((-0.35, 0.15, 1.3), (0.35, 1.8, 3.0))
    elif kind == "corner":
        for side, long in ((0, 4.8), (1, 4.2)):
            out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
            along = np.cross((0, 0, 1), out)
            frame = Frame(-along * (long / 2 - 0.3) * (1 if side else -1) * (-1 if side else 1), out)
            sign = 1 if side == 0 else -1
            frame = Frame(along * sign * (long / 2 - 0.32), out)
            broken_wall(m, frame, long, lambda s, sign=sign, long=long, k=side * 9: 5.0 - 0.9 * (s * sign + long / 2) + wave(s, k))
            m.solid((-0.35, -long / 2, -0.6), (0.35, long / 2, 2.2), frame)
        rubble(m, 30, (1.6, 1.6, 0), (1.1, 1.1))
    elif kind == "tower":
        # A ring of stones.
        radius, thick, h = 3.1, 0.8, -0.6
        lowest = rng.uniform(0, math.tau)
        while h < 8.4:
            row = rng.uniform(0.28, 0.42)
            for r0, r1 in ((radius - thick / 2, radius), (radius - thick, radius - thick / 2)):
                n = int(math.tau * r1 / 0.62)
                edges = np.linspace(0, math.tau, n + 1) + rng.uniform(0, 1)
                for a, b in zip(edges[:-1], edges[1:] - 0.012):
                    middle = (a + b) / 2
                    limit = 4.9 + 2.6 * math.cos(middle - lowest) + bumps[int(middle * 3) % 40]
                    gate = abs((middle + math.pi) % math.tau - math.pi) < 0.24
                    if h + row / 2 > limit or gate and h < 2.1:
                        continue
                    push = rng.uniform(-0.03, 0.04)
                    shape = [[(r1 + push if x else r0) * math.cos(b if y else a), (r1 + push if x else r0) * math.sin(b if y else a), h + (row - 0.012 if z else 0)] for z in (0, 1) for y in (0, 1) for x in (0, 1)]
                    m.stones = getattr(m, "stones", []) + [shape]
            h += row
        m.bricks("Stone", np.array(m.stones), chamfer=0.045, jitter=0.016, tint=(0.74, 0.73, 0.66), vary=0.24)
        m.box("Stone", (radius - thick - 0.05, -0.85, 2.1), (radius + 0.08, 0.85, 2.5), chamfer=0.05, jitter=0.02, tint=(0.78, 0.76, 0.7))
        rubble(m, 40, (3.6, 1.5, 0), (1.6, 1.9))
        for k in range(12):
            a = math.tau * (k + 0.5) / 12
            if abs((a + math.pi) % math.tau - math.pi) < 0.3:
                continue
            m.solid((-thick / 2, -0.82, -0.6), (thick / 2, 0.82, 2.4 + 2.2 * max(0, math.cos(a - lowest))), Frame(np.array([math.cos(a), math.sin(a), 0]) * (radius - thick / 2), (math.cos(a), math.sin(a), 0)))
    elif kind == "rubble":
        rubble(m, 60, (0, 0, 0), (1.3, 1.6))
        m.solid((-1.0, -1.2, -0.3), (1.0, 1.2, 0.3))
    return m


def dry_wall(seed):
    """Three metres of a wall of loose stones."""
    m = Model(seed)
    for way in (-1, 1):
        shape = pieces(m.rng, 3.06, -0.35, 0.78, (0.13, 0.24), (0.18, 0.5))
        n = len(shape)
        lean = 0.27 - 0.07 * shape[..., 2]
        rim = lean + m.rng.uniform(-0.03, 0.03, n)[:, None]
        shape[..., 0] = np.where(shape[..., 0] > 0.5, rim if way > 0 else 0.03, -0.03 if way > 0 else -rim)
        shape[..., 1:] = shape.mean(1, keepdims=True)[..., 1:] + (shape[..., 1:] - shape.mean(1, keepdims=True)[..., 1:]) * 0.96
        m.bricks("Stone", shape, chamfer=m.rng.uniform(0.025, 0.05, n), jitter=0.018, tint=(0.80, 0.78, 0.72), vary=0.26)
    s, caps = -1.5, []
    while s < 1.5:
        e = min(s + m.rng.uniform(0.12, 0.22), 1.54)
        caps.append(corners((-0.24, s, 0.76), (0.24, e - 0.01, 0.98 + m.rng.uniform(-0.05, 0.06)))[0])
        s = e
    m.bricks("Stone", np.array(caps), chamfer=0.045, jitter=0.02, tint=(0.80, 0.78, 0.72), vary=0.26)
    m.solid((-0.25, -1.5, -0.35), (0.25, 1.5, 0.98))
    return m


# What stands around the houses and along the roads. Things along a road run along Y.


def fence(seed, picket=False):
    m = Model(seed)
    rng = m.rng
    if picket:
        at = np.arange(-1.44, 1.45, 0.18)
        high = 0.95 + rng.uniform(-0.02, 0.02, len(at))
        shape = corners(np.stack([np.full(len(at), 0.02), at - 0.045, np.full(len(at), 0.04)], -1), np.stack([np.full(len(at), 0.045), at + 0.045, high], -1))
        m.bricks("Wood", shape, grain=2, tint=GREY, vary=0.16, jitter=0.004)
        m.box("Wood", [(-0.03, -1.5, h) for h in (0.25, 0.7)], [(0.02, 1.5, h + 0.08) for h in (0.25, 0.7)], tint=GREY)
        m.box("Wood", (-0.07, -1.55, -0.5), (0.03, -1.45, 1.08), grain=2, tint=GREY)
    else:
        m.logs("Bark", [(0, -1.5, -0.6)], [(rng.uniform(-0.03, 0.03), -1.5, 1.2)], 0.085, 0.075, 10, tint=(0.9, 0.85, 0.8))
        rails = [0.34, 0.68, 1.02]
        m.logs("Bark", [(0.07 * (-1) ** k, -1.66, h + rng.uniform(-0.04, 0.04)) for k, h in enumerate(rails)], [(0.07 * (-1) ** k, 1.66, h + rng.uniform(-0.04, 0.04)) for k, h in enumerate(rails)], [0.05, 0.055, 0.06], [0.045, 0.05, 0.05], 8, tint=(0.9, 0.85, 0.8))
    m.solid((-0.08, -1.55, -0.4), (0.08, 1.55, 1.1))
    return m


def lamp(seed=0):
    m = Model(seed)
    m.box("Wood", (-0.075, -0.075, -0.6), (0.075, 0.075, 3.1), grain=2, tint=DARK, chamfer=0.015)
    m.box("Wood", (-0.06, -0.05, 2.85), (0.75, 0.05, 2.95), grain=0, tint=DARK)
    m.bricks("Wood", np.array([[[0.04 + (0.42 if z else 0.0) + (0.07 if x else 0), 0.035 if y else -0.035, 2.86 if z else 2.42] for z in (0, 1) for y in (0, 1) for x in (0, 1)]]), grain=2, tint=DARK)
    m.logs("Iron", [(0.62, 0, 2.86)], [(0.62, 0, 2.72)], 0.012, sides=6, caps=None)
    m.box("Light", (0.55, -0.07, 2.42), (0.69, 0.07, 2.64), chamfer=0.005, vary=0.0)
    m.box("Iron", [(0.62 + sx * 0.09 - 0.012, sy * 0.09 - 0.012, 2.38) for sx in (-1, 1) for sy in (-1, 1)] + [(0.51, -0.11, 2.35), (0.51, -0.11, 2.66)], [(0.62 + sx * 0.09 + 0.012, sy * 0.09 + 0.012, 2.67) for sx in (-1, 1) for sy in (-1, 1)] + [(0.73, 0.11, 2.39), (0.73, 0.11, 2.7)], chamfer=0.004)
    m.solid((-0.1, -0.1, -0.6), (0.1, 0.1, 3.1))
    return m


def signpost(seed):
    m = Model(seed)
    m.logs("Bark", [(0, 0, -0.6)], [(0, 0, 2.7)], 0.075, 0.06, 10)
    for k in range(2 + seed % 2):
        turn = turn_z(m.rng.uniform(-0.5, 0.5) + (math.pi if k % 2 else 0) + math.pi / 2)
        h = 2.35 - k * 0.27
        shape = np.array([[[0.09 if x else 0.055, (0.98 if y and z else 0.98) if y else -0.12, h + (0.2 if z else 0.0)] for z in (0, 1) for y in (0, 1) for x in (0, 1)]], float)
        tip = np.array([[[0.09 if x else 0.055, 1.16 if y else 0.98, h + (0.1 + (0.012 if z else -0.012) if y else (0.2 if z else 0.0))] for z in (0, 1) for y in (0, 1) for x in (0, 1)]], float)
        m.bricks("Wood", np.concatenate([shape, tip]) @ turn, tint=HONEY, chamfer=0.006, vary=0.05)
    m.solid((-0.1, -0.1, -0.6), (0.1, 0.1, 2.7))
    return m


def shrine(seed=0):
    """A small shrine at the side of the road."""
    m = Model(seed)
    m.box("Stone", (-0.3, -0.3, -0.5), (0.3, 0.3, 0.55), chamfer=0.04, jitter=0.015, tint=(0.8, 0.78, 0.74))
    m.box("Plaster", (-0.22, -0.22, 0.55), (0.22, 0.22, 1.5), chamfer=0.02, tint=WHITE, vary=0.0)
    m.box("Stone", (-0.3, -0.3, 1.5), (0.3, 0.3, 1.62), chamfer=0.03, tint=(0.8, 0.78, 0.74))
    m.box("Plaster", [(-0.24, -0.26, 1.62), (-0.24, -0.26, 1.62), (-0.24, 0.2, 1.62)], [(-0.18, 0.26, 2.3), (0.24, -0.2, 2.3), (0.24, 0.26, 2.3)], chamfer=0.01, tint=WHITE, vary=0.0)
    m.box("Light", (-0.05, -0.03, 1.62), (0.01, 0.03, 1.78), chamfer=0.01, vary=0.0)
    m.box("Leaves", (-0.17, -0.12, 1.66), (-0.15, 0.12, 2.1), tint=(0.12, 0.2, 0.36), vary=0.0)
    for way in (-1, 1):
        slope(m, Frame((0, way * 0.46, 2.2), (0, way * 0.6, 0.8), (0, -way * 0.8, 0.6)), 0.8, 0.58, "shingles", exposure=0.13)
        m.box("Wood", (-0.05, -0.4, 0.0), (-0.002, 0.4, 0.58), Frame((0, way * 0.46, 2.2), (0, way * 0.6, 0.8), (0, -way * 0.8, 0.6)), tint=DARK)
    m.solid((-0.3, -0.3, -0.5), (0.3, 0.3, 2.5))
    return m


def bench(seed=0):
    m = Model(seed)
    m.bricks("Wood", corners([(-0.2, -0.95, 0.42)], [(0.2, 0.95, 0.5)]), tint=HONEY, chamfer=0.02, jitter=0.006)
    m.box("Stone", [(-0.17, s - 0.13, -0.3) for s in (-0.65, 0.65)], [(0.17, s + 0.13, 0.42) for s in (-0.65, 0.65)], chamfer=0.03, jitter=0.012, tint=(0.8, 0.78, 0.74))
    m.solid((-0.2, -0.95, -0.3), (0.2, 0.95, 0.5))
    return m


def table(seed=0):
    m = Model(seed)
    edges = np.linspace(-0.4, 0.4, 5)
    m.box("Wood", [(a, -1.0, 0.72) for a in edges[:-1]], [(b - 0.01, 1.0, 0.77) for b in edges[1:]], tint=HONEY)
    for x in (-0.72, 0.72):
        m.box("Wood", (x - 0.15, -1.0, 0.42), (x + 0.15, 1.0, 0.47), tint=HONEY)
    for y in (-0.7, 0.7):
        m.box("Wood", (-0.72, y - 0.04, 0.32), (0.72, y + 0.04, 0.42), grain=0, tint=BROWN)
        m.box("Wood", [(-0.32, y - 0.04, -0.2), (0.22, y - 0.04, -0.2)], [(-0.22, y + 0.04, 0.72), (0.32, y + 0.04, 0.72)], grain=2, tint=BROWN)
        m.box("Wood", [(-0.72, y - 0.04, -0.2), (0.62, y - 0.04, -0.2)], [(-0.62, y + 0.04, 0.42), (0.72, y + 0.04, 0.42)], grain=2, tint=BROWN)
    m.solid((-0.42, -1.0, -0.2), (0.42, 1.0, 0.77))
    m.solid((-0.87, -1.0, -0.2), (0.87, 1.0, 0.47))
    return m


def woodpile(seed, wide=2.6, high=1.25):
    """Split wood, under a small roof."""
    m = Model(seed)
    rng, r = m.rng, 0.085
    start, end, sizes, h, k = [], [], [], r + 0.12, 0
    while h < high:
        at = np.arange(-wide / 2 + r + (r if k % 2 else 0), wide / 2 - r * 0.5, 2 * r)
        for s in at:
            push = rng.uniform(-0.05, 0.05)
            start.append((-0.22 + push, s, h))
            end.append((0.22 + push, s, h))
            sizes.append(rng.uniform(0.82, 1.02) * r)
        h += r * 1.74
        k += 1
    m.logs("Bark", start, end, sizes, sides=7, tint=(0.95, 0.9, 0.85), vary=0.25, cap_tint=(0.95, 0.86, 0.72))
    m.logs("Bark", [(x, s, -0.3) for x in (-0.16, 0.16) for s in (-wide / 2 - 0.07, wide / 2 + 0.07)], [(x, s, high + (0.42 if x < 0 else 0.22)) for x in (-0.16, 0.16) for s in (-wide / 2 - 0.07, wide / 2 + 0.07)], 0.05, sides=8)
    m.box("Wood", [(-0.25, -wide / 2, 0.02), (0.1, -wide / 2, 0.02)], [(-0.12, wide / 2, 0.12), (0.22, wide / 2, 0.12)], tint=BROWN)
    lean = Frame((0.5, 0, high + 0.12), (0.21, 0, 0.98), (-0.98, 0, 0.21))
    m.box("Wood", (-0.04, -wide / 2 - 0.25, 0.0), (0.0, wide / 2 + 0.25, 1.0), lean, tint=BROWN)
    slope(m, lean, wide + 0.5, 0.98, "shingles")
    m.solid((-0.28, -wide / 2 - 0.1, -0.2), (0.28, wide / 2 + 0.1, high + 0.3))
    return m


def log_stack(seed):
    m = Model(seed)
    rng, start, end, sizes = m.rng, [], [], []
    r = 0.2
    for row, count in enumerate((6, 5, 4, 2)):
        for k in range(count):
            y = (k - (count - 1) / 2) * 2 * r * 1.04
            push = rng.uniform(-0.3, 0.3)
            start.append((-2.6 + push, y, r + row * r * 1.75))
            end.append((2.6 + push + rng.uniform(-0.2, 0.2), y, r + row * r * 1.75))
            sizes.append(r * rng.uniform(0.82, 1.03))
    m.logs("Bark", start, end, sizes, np.array(sizes) * 0.92, 14, vary=0.15)
    m.logs("Bark", [(x, s * 1.32, -0.4) for x in (-1.6, 1.6) for s in (-1, 1)], [(x, s * 1.32, 1.3) for x in (-1.6, 1.6) for s in (-1, 1)], 0.06, sides=8)
    m.solid((-2.7, -1.25, 0), (2.7, 1.25, 0.75))
    m.solid((-2.7, -0.8, 0.75), (2.7, 0.8, 1.45))
    return m


def crate(seed=0):
    m = Model(seed)
    h, n = 0.42, 5
    edges = np.linspace(-h, h, n + 1)
    for side in range(4):
        out = np.array([1.0, 0, 0]) @ turn_z(side * math.pi / 2)
        frame = Frame(out * h, out)
        m.box("Wood", [(-0.02, -h, a + h + 0.01) for a in edges[:-1]], [(0.0, h, b + h) for b in edges[1:]], frame, tint=HONEY, vary=0.2)
        m.box("Wood", [(0.0, -h - 0.02, 0.0), (0.0, h - 0.08, 0.0)], [(0.025, -h + 0.08, 2 * h + 0.02), (0.025, h + 0.02, 2 * h + 0.02)], frame, tint=HONEY, grain=2)
        m.bricks("Wood", np.array([[[0.022 if x else 0.002, (h - 0.08) * (1 if z else -1) + (0.05 if y else -0.05), 2 * h if z else 0.02] for z in (0, 1) for y in (0, 1) for x in (0, 1)]]), frame, tint=HONEY, grain=2)
    m.box("Wood", [(-h, a, 2 * h) for a in edges[:-1]], [(h, b - 0.008, 2 * h + 0.02) for b in edges[1:]], grain=0, tint=HONEY, vary=0.2)
    m.solid((-h, -h, 0), (h, h, 2 * h + 0.02))
    return m


def barrel(seed=0):
    m = Model(seed)
    staves, rows = 18, [(0.0, 0.25), (0.16, 0.29), (0.45, 0.315), (0.74, 0.29), (0.9, 0.25)]
    shape = []
    for (z0, r0), (z1, r1) in zip(rows, rows[1:]):
        for k in range(staves):
            a, b = math.tau * k / staves, math.tau * (k + 0.97) / staves
            shape.append([[((r1 if z else r0) - (0 if x else 0.025)) * math.cos(b if y else a), ((r1 if z else r0) - (0 if x else 0.025)) * math.sin(b if y else a), z1 if z else z0] for z in (0, 1) for y in (0, 1) for x in (0, 1)])
    m.bricks("Wood", np.array(shape), grain=2, chamfer=0.003, tint=BROWN, vary=0.16)
    for z, r in ((0.05, 0.268), (0.24, 0.3), (0.62, 0.3), (0.81, 0.268)):
        m.logs("Iron", [(0, 0, z)], [(0, 0, z + 0.05)], r + 0.006, sides=24, caps=None)
    m.logs("Wood", [(0, 0, 0.86)], [(0, 0, 0.875)], 0.24, sides=20, caps="Wood", tint=BROWN, cap_tint=BROWN)
    m.solid_hull([(r * math.cos(a), r * math.sin(a), z) for z, r in ((0, 0.25), (0.45, 0.32), (0.9, 0.25)) for a in np.linspace(0, math.tau, 9)[:-1]])
    return m


def sacks(seed):
    m = Model(seed)
    m.lumps("Cloth", [(0, -0.3, 0.2), (0.05, 0.32, 0.2), (0, 0.02, 0.5)], [(0.27, 0.36, 0.24), (0.26, 0.35, 0.23), (0.27, 0.36, 0.2)], 0.05, 8, 14, tint=(0.82, 0.72, 0.54), squash=0.7)
    m.solid((-0.27, -0.65, 0), (0.3, 0.66, 0.62))
    return m


def cart(seed=0):
    """A hay cart with two wheels, its shafts on the ground."""
    m = Model(seed)
    edges = np.linspace(-0.55, 0.55, 7)
    m.box("Wood", [(-1.1, a, 0.78) for a in edges[:-1]], [(1.1, b - 0.01, 0.82) for b in edges[1:]], grain=0, tint=BROWN)
    m.box("Wood", [(-1.1, s, 0.82 + k * 0.2) for s in (-0.6, 0.55) for k in range(2)], [(1.1, s + 0.05, 0.98 + k * 0.2) for s in (-0.6, 0.55) for k in range(2)], grain=0, tint=BROWN)
    m.box("Wood", [(x, s, 0.66) for x in (-1.0, 0.0, 0.95) for s in (-0.63, 0.6)], [(x + 0.06, s + 0.04, 1.32) for x in (-1.0, 0.0, 0.95) for s in (-0.63, 0.6)], grain=2, tint=BROWN)
    m.box("Wood", (-1.12, -0.55, 0.82), (-1.07, 0.55, 1.2), tint=BROWN)
    shafts = np.array([[[(3.0 if x else 0.9), s + (0.035 if y else -0.035), (0.05 if x else 0.72) + (0.07 if z else 0)] for z in (0, 1) for y in (0, 1) for x in (0, 1)] for s in (-0.45, 0.45)])
    m.bricks("Wood", shafts, grain=0, tint=BROWN)
    m.logs("Wood", [(-0.1, -0.85, 0.6)], [(-0.1, 0.85, 0.6)], 0.045, sides=10, caps="Wood", tint=DARK, cap_tint=DARK)
    for y in (-0.74, 0.74):
        n = 12
        rim = []
        for k in range(n):
            a, b = math.tau * k / n, math.tau * (k + 1) / n
            rim.append([[-0.1 + (0.6 if x else 0.51) * math.cos(a if y_ else b), y + (0.035 if z else -0.035), 0.6 + (0.6 if x else 0.51) * math.sin(a if y_ else b)] for z in (0, 1) for y_ in (0, 1) for x in (0, 1)])
        m.bricks("Wood", np.array(rim), tint=DARK, chamfer=0.006)
        spokes = [math.tau * (k + 0.5) / 10 for k in range(10)]
        m.logs("Wood", [(-0.1, y, 0.6)] * 10, [(-0.1 + 0.53 * math.cos(a), y, 0.6 + 0.53 * math.sin(a)) for a in spokes], 0.024, sides=6, caps=None, tint=DARK)
        m.logs("Wood", [(-0.1, y - 0.08, 0.6)], [(-0.1, y + 0.08, 0.6)], 0.1, sides=12, caps="Wood", tint=DARK, cap_tint=DARK)
    m.lumps("Straw", [(-0.2, 0, 1.05), (0.4, 0.1, 1.0)], [(0.85, 0.56, 0.5), (0.6, 0.5, 0.36)], 0.09, 9, 18, tint=(1.0, 0.95, 0.8))
    m.solid((-1.1, -0.8, 0.1), (1.1, 0.8, 1.4))
    return m


def hay(kind, seed):
    m = Model(seed)
    if kind == "bale":
        m.logs("Straw", [(0, -0.62, 0.66)], [(0, 0.62, 0.66)], 0.68, sides=28, caps="Straw", vary=0.0)
        for y in (-0.35, 0.0, 0.35):
            m.logs("Cloth", [(0, y - 0.008, 0.66)], [(0, y + 0.008, 0.66)], 0.686, sides=28, caps=None, tint=(0.35, 0.28, 0.18))
        m.solid_hull([(0.68 * math.cos(a), y, 0.66 + 0.68 * math.sin(a)) for y in (-0.62, 0.62) for a in np.linspace(0, math.tau, 13)[:-1]])
    else:
        # Hay left to dry around a pole.
        rows, sides = 14, 26
        v, a = np.linspace(0, 1, rows + 1), np.linspace(0, math.tau, sides + 1)
        radius = 0.9 * np.sqrt(np.clip(1 - v**1.6, 0, 1)) * (1 + 0.12 * np.sin(v * 9)) + 0.05
        bump = 1 + m.rng.uniform(-0.07, 0.07, (rows + 1, sides + 1))
        bump[:, -1] = bump[:, 0]
        r = radius[:, None] * bump
        points = np.stack([r * np.cos(a), r * np.sin(a), np.broadcast_to(v[:, None] * 2.3 + 0.1, r.shape)], -1)
        along, up = np.roll(points[:, :-1], -1, 1) - np.roll(points[:, :-1], 1, 1), np.gradient(points[:, :-1], axis=0)
        normals = unit(np.cross(along, up))
        normals = np.concatenate([normals, normals[:, :1]], 1)
        uvs = np.stack([np.broadcast_to(a / math.tau * 4, r.shape), np.broadcast_to(v[:, None] * 2, r.shape)], -1)
        i, j = np.meshgrid(np.arange(rows), np.arange(sides), indexing="ij")
        p = lambda i, j: i * (sides + 1) + j
        faces = np.concatenate([np.stack([p(i, j), p(i, j + 1), p(i + 1, j + 1)], -1).reshape(-1, 3), np.stack([p(i, j), p(i + 1, j + 1), p(i + 1, j)], -1).reshape(-1, 3)])
        m.add("Straw", points.reshape(-1, 3), normals.reshape(-1, 3), uvs.reshape(-1, 2), (0.95, 0.88, 0.72), faces)
        m.logs("Bark", [(0, 0, -0.5)], [(0.04, 0.02, 2.75)], 0.045, 0.03, 8)
        m.solid_hull([(r * math.cos(a), r * math.sin(a), z) for z, r in ((0, 0.85), (1.2, 0.7), (2.3, 0.15)) for a in np.linspace(0, math.tau, 9)[:-1]])
    return m


def trough(seed=0):
    m = Model(seed)
    m.box("Wood", [(-0.32, -1.1, 0.25), (-0.36, -1.1, 0.25), (0.28, -1.1, 0.25), (-0.32, -1.1, 0.3), (-0.32, 1.02, 0.3)], [(0.32, 1.1, 0.31), (-0.28, 1.1, 0.7), (0.36, 1.1, 0.7), (0.32, -1.02, 0.68), (0.32, 1.1, 0.68)], tint=BROWN)
    m.box("Water", (-0.29, -1.03, 0.58), (0.29, 1.03, 0.6), chamfer=0.0, vary=0.0)
    m.box("Stone", [(-0.34, s - 0.14, -0.3) for s in (-0.7, 0.7)], [(0.34, s + 0.14, 0.25) for s in (-0.7, 0.7)], chamfer=0.04, jitter=0.02, tint=(0.8, 0.78, 0.74))
    m.logs("Bark", [(-0.62, 0, -0.5), (-0.62, 0, 0.98)], [(-0.62, 0, 1.25), (-0.12, 0, 0.92)], [0.09, 0.045], sides=10)
    m.solid((-0.72, -1.1, -0.3), (0.36, 1.1, 0.7))
    return m


def well(seed=0):
    m = Model(seed)
    rng, h, shape = m.rng, -0.5, []
    while h < 0.85:
        row = min(rng.uniform(0.18, 0.26), 0.86 - h)
        n = 13
        edges = np.linspace(0, math.tau, n + 1) + rng.uniform(0, 1)
        for a, b in zip(edges[:-1], edges[1:] - 0.015):
            out = 0.95 + rng.uniform(-0.02, 0.03)
            shape.append([[(out if x else 0.66) * math.cos(b if y else a), (out if x else 0.66) * math.sin(b if y else a), h + (row - 0.01 if z else 0)] for z in (0, 1) for y in (0, 1) for x in (0, 1)])
        h += row
    m.bricks("Stone", np.array(shape), chamfer=0.035, jitter=0.012, tint=(0.8, 0.77, 0.72), vary=0.22)
    m.logs("Water", [(0, 0, 0.2)], [(0, 0, 0.21)], 0.68, sides=20, caps="Water")
    m.box("Wood", [(-0.07, s - 0.07, 0.3) for s in (-0.82, 0.82)], [(0.07, s + 0.07, 2.25) for s in (-0.82, 0.82)], grain=2, tint=BROWN)
    m.logs("Bark", [(0, -0.95, 1.75)], [(0, 0.95, 1.75)], 0.07, sides=10)
    m.logs("Cloth", [(0, -0.12, 1.75)], [(0, 0.12, 1.75)], 0.1, sides=12, tint=(0.6, 0.5, 0.36))
    m.logs("Cloth", [(0.09, 0, 1.75)], [(0.09, 0, 1.1)], 0.012, sides=5, caps=None, tint=(0.6, 0.5, 0.36))
    m.logs("Wood", [(0.09, 0, 0.8)], [(0.09, 0, 1.08)], 0.12, 0.15, 14, caps="Wood", tint=BROWN, cap_tint=DARK)
    for way in (-1, 1):
        lean = Frame((way * 0.95, 0, 2.05), (way * 0.55, 0, 0.83), (-way * 0.83, 0, 0.55))
        m.box("Wood", (-0.04, -1.2, 0.0), (0.0, 1.2, 1.15), lean, tint=BROWN)
        slope(m, lean, 2.4, 1.13, "shingles", exposure=0.24)
    m.solid_hull([(0.96 * math.cos(a), 0.96 * math.sin(a), z) for z in (-0.5, 0.86) for a in np.linspace(0, math.tau, 13)[:-1]])
    m.solid((-1.0, -1.2, 2.1), (1.0, 1.2, 2.7))
    return m


def stall(seed, colors):
    """A stand of the market."""
    m = Model(seed)
    ends = [(x, y) for x in (-0.95, 0.95) for y in (-1.4, 1.4)]
    m.box("Wood", [(x - 0.04, y - 0.04, -0.3) for x, y in ends], [(x + 0.04, y + 0.04, 2.55 if x < 0 else 2.1) for x, y in ends], grain=2, tint=HONEY)
    m.box("Wood", [(0.15, -1.45, 0.82), (-0.95, -1.4, 2.42), (0.92, -1.4, 2.0)], [(1.05, 1.45, 0.87), (-0.9, 1.4, 2.5), (0.98, 1.4, 2.08)], tint=HONEY)
    edges = np.linspace(-1.42, 1.42, 14)
    m.box("Wood", [(0.96, a, 0.0) for a in edges[:-1]], [(0.99, b - 0.01, 0.82) for b in edges[1:]], grain=2, tint=HONEY, vary=0.2)
    columns, rows = 13, 9
    y, v = np.linspace(-1.55, 1.55, columns), np.linspace(0, 1, rows)
    grid = np.zeros((rows, columns, 3))
    for i, t in enumerate(v):
        x = -1.05 + 2.4 * t
        grid[i, :, 0], grid[i, :, 1] = x, y
        grid[i, :, 2] = 2.62 - 0.62 * t - 0.09 * math.sin(t * math.pi) - (0.06 * np.abs(np.sin(y * 3)) if t > 0.3 else 0)
    drop = grid[-1:].copy()
    drop[..., 2] -= 0.2 + 0.05 * (np.arange(columns) % 2)
    m.cloth("Cloth", np.concatenate([grid, drop]), stripes=colors)
    # Fruit and bread.
    for k in range(5):
        y0 = -1.15 + k * 0.57
        m.box("Wood", [(0.3, y0 - 0.22, 0.87), (0.3, y0 - 0.22, 0.87), (0.3, y0 + 0.2, 0.87), (0.3, y0 - 0.22, 0.87), (0.88, y0 - 0.22, 0.87)], [(0.9, y0 + 0.22, 0.89), (0.9, y0 - 0.2, 1.0), (0.9, y0 + 0.22, 1.0), (0.32, y0 + 0.22, 1.0), (0.9, y0 + 0.22, 1.0)], tint=BROWN)
        n = 26
        at = np.stack([m.rng.uniform(0.37, 0.83, n), m.rng.uniform(y0 - 0.15, y0 + 0.15, n), m.rng.uniform(0.92, 1.02, n)], -1)
        m.lumps("Leaves", at, np.full((n, 3), 0.045), 0.04, 5, 8, tint=[(0.6, 0.06, 0.03), (0.72, 0.42, 0.05), (0.25, 0.4, 0.08), (0.62, 0.42, 0.2), (0.75, 0.62, 0.12)][k], vary=0.2)
    m.solid((0.15, -1.45, -0.2), (1.05, 1.45, 0.9))
    for x, y in ends:
        m.solid((x - 0.06, y - 0.06, -0.3), (x + 0.06, y + 0.06, 2.3))
    return m


def tent(seed, tint):
    m = Model(seed)
    long, wide, high = 2.6, 1.9, 1.55
    rows, columns = 9, 12
    for way in (-1, 1):
        s, t = np.meshgrid(np.linspace(-long / 2, long / 2, columns), np.linspace(0, 1, rows))
        sag = 0.1 * np.sin(t * math.pi) * (0.6 + 0.4 * np.cos(s / long * math.tau))
        grid = np.stack([s, way * (wide / 2 + 0.12) * t - way * sag, 0.03 + (high - 0.06 * np.cos(s / long * math.pi)) * (1 - t)], -1)
        m.cloth("Cloth", grid if way > 0 else grid[:, ::-1], tint=tint)
    # Its back is closed, its front half open.
    for x, open_ in ((-long / 2 + 0.03, 0.0), (long / 2 - 0.05, 0.55)):
        for way in (-1, 1):
            t = np.linspace(0, 1, 5)[:, None]
            inner, outer = np.array([[x, way * open_ * wide / 2, 0.02]]), np.array([[x, way * wide / 2, 0.02]])
            top = np.array([[x, 0.0, high - 0.08]])
            grid = np.stack([top + (inner - top) * t, top + (outer - top) * t], 1)
            m.cloth("Cloth", grid if way > 0 else grid[:, ::-1], tint=np.array(tint) * 0.85)
    m.logs("Bark", [(x, 0, -0.3) for x in (-long / 2, long / 2)], [(x, 0, high + 0.12) for x in (-long / 2, long / 2)], 0.03, sides=8)
    pegs = [(x, way * (wide / 2 + 0.75)) for x in (-long / 2, 0, long / 2) for way in (-1, 1)]
    m.logs("Cloth", [(x, 0 if x else way_ * 0.4, high * (1 if x else 0.62)) for x, way_ in ((p[0], math.copysign(1, p[1])) for p in pegs)], [(x, y, 0.05) for x, y in pegs], 0.008, sides=5, caps=None, tint=(0.8, 0.74, 0.6))
    m.logs("Bark", [(x, y, -0.15) for x, y in pegs], [(x, y * 1.03, 0.14) for x, y in pegs], 0.018, sides=6)
    m.box("Cloth", (-long / 2 + 0.1, -wide / 2 + 0.15, 0.01), (long / 2 - 0.1, wide / 2 - 0.15, 0.05), chamfer=0.01, tint=(0.45, 0.34, 0.22), vary=0.0)
    m.solid_hull([(x, y, z) for x in (-long / 2, long / 2) for y, z in ((-wide / 2, 0), (wide / 2, 0), (0, high))])
    return m


def campfire(seed=0):
    m = Model(seed)
    n = 11
    a = np.arange(n) * math.tau / n
    size = m.rng.uniform(0.09, 0.15, (n, 3))
    at = np.stack([0.55 * np.cos(a), 0.55 * np.sin(a), size[:, 2] * 0.5], -1)
    m.bricks("Stone", corners(at - size, at + size), chamfer=0.05, jitter=0.03, tint=(0.6, 0.58, 0.55), vary=0.2)
    m.logs("Ash", [(0, 0, 0)], [(0, 0, 0.03)], 0.46, sides=16, caps="Ash", vary=0.0)
    k = np.arange(7) * math.tau / 7
    m.logs("Bark", np.stack([0.38 * np.cos(k), 0.38 * np.sin(k), np.full(7, 0.05)], -1), np.stack([0.05 * np.cos(k + 1), 0.05 * np.sin(k + 1), np.full(7, 0.42)], -1), 0.045, sides=8, tint=(0.35, 0.3, 0.27))
    m.solid((-0.6, -0.6, 0), (0.6, 0.6, 0.25))
    return m


def beehives(seed=0):
    m = Model(seed)
    m.box("Wood", [(-0.3, -1.0, 0.42)], [(0.3, 1.0, 0.48)], tint=GREY)
    m.box("Wood", [(x, y, -0.2) for x in (-0.25, 0.19) for y in (-0.9, 0.84)], [(x + 0.06, y + 0.06, 0.42) for x in (-0.25, 0.19) for y in (-0.9, 0.84)], grain=2, tint=GREY)
    for y, color in ((-0.65, BLUE), (0.0, CREAM), (0.65, GREEN)):
        for k in range(3):
            m.box("Wood", (-0.22, y - 0.24, 0.48 + k * 0.22), (0.22, y + 0.24, 0.69 + k * 0.22), tint=color, vary=0.06)
        m.box("Ash", (0.215, y - 0.12, 0.49), (0.225, y + 0.12, 0.515), chamfer=0.0)
        m.box("Wood", (-0.27, y - 0.28, 1.14), (0.28, y + 0.28, 1.19), tint=GREY)
    m.solid((-0.3, -1.0, -0.2), (0.3, 1.0, 1.19))
    return m


def cairn(seed):
    m = Model(seed)
    h, shape = -0.1, []
    for size in np.linspace(0.46, 0.12, 9):
        half = np.array([size, size * m.rng.uniform(0.75, 1.0), m.rng.uniform(0.07, 0.11)])
        at = np.array([m.rng.uniform(-0.05, 0.05), m.rng.uniform(-0.05, 0.05), h + half[2]])
        shape.append(corners(-half, half)[0] @ turn_z(m.rng.uniform(0, math.tau)) + at)
        h += half[2] * 1.9
    m.bricks("Stone", np.array(shape), chamfer=0.055, jitter=0.035, tint=(0.8, 0.78, 0.74), vary=0.2)
    rubble(m, 9, (0, 0, 0), (0.45, 0.45), (0.08, 0.2))
    m.solid_hull([(r * math.cos(a), r * math.sin(a), z) for z, r in ((-0.1, 0.45), (h, 0.12)) for a in np.linspace(0, math.tau, 9)[:-1]])
    return m


def scarecrow(seed=0):
    m = Model(seed)
    m.logs("Bark", [(0, 0, -0.5), (0, -0.75, 1.35)], [(0, 0, 1.9), (0, 0.75, 1.38)], [0.04, 0.03], sides=8)
    m.lumps("Cloth", [(0.02, 0, 1.78)], [(0.13, 0.12, 0.16)], 0.03, 8, 12, tint=(0.8, 0.68, 0.46))
    m.lumps("Cloth", [(0, 0, 1.12)], [(0.17, 0.27, 0.4)], 0.05, 9, 14, tint=(0.34, 0.2, 0.14))
    m.logs("Cloth", [(0, -0.24, 1.36), (0, 0.24, 1.37)], [(0, -0.68, 1.33), (0, 0.68, 1.35)], 0.085, 0.07, 10, caps="Straw", tint=(0.34, 0.2, 0.14))
    m.logs("Straw", [(0, 0, 1.88)], [(0, 0, 1.9)], 0.3, 0.29, 18, caps="Straw", tint=(0.85, 0.74, 0.5))
    m.logs("Straw", [(0, 0, 1.9)], [(0, 0, 2.06)], 0.14, 0.1, 14, caps="Straw", tint=(0.85, 0.74, 0.5))
    m.solid((-0.1, -0.1, -0.5), (0.1, 0.1, 2.0))
    return m


def everything():
    """Every model, by its name."""
    out = {
        "house_stone_large": house(1, 11.0, 9.0, 3, "stone", "planks", 0.42, 0, BROWN, shutter=GREEN),
        "house_timber": house(2, 9.6, 8.4, 2, "stone", "planks", 0.44, 0, DARK, shutter=RED, stones=True),
        "house_plaster": house(3, 10.4, 8.0, 2, "plaster", "planks", 0.44, 0, HONEY, shutter=GREEN),
        "house_white": house(4, 9.0, 7.6, 2, "plaster", "plaster", 0.52, 1, BROWN, CREAM, BLUE, "slate", with_balcony=False),
        "house_small": house(5, 7.4, 6.2, 1, "stone", "planks", 0.56, 1, BROWN, shutter=RED, with_balcony=False),
        "house_cottage": house(6, 8.2, 6.6, 1, "plaster", "boards", 0.6, 1, GREY, WHITE, GREEN, "slate", with_balcony=False),
        "barn_large": barn(7, 13.0, 9.0), "barn_small": barn(8, 8.0, 6.4, BROWN),
        "cabin": cabin(9), "chapel": chapel(10), "watchtower": watchtower(11),
        "ruin_wall": ruin("wall", 12), "ruin_window": ruin("window", 13), "ruin_corner": ruin("corner", 14), "ruin_tower": ruin("tower", 15), "ruin_rubble": ruin("rubble", 16),
        "stone_wall_a": dry_wall(17), "stone_wall_b": dry_wall(18), "fence_a": fence(19), "fence_b": fence(20), "fence_picket": fence(21, True),
        "lamp": lamp(), "signpost_a": signpost(22), "signpost_b": signpost(23), "shrine": shrine(24), "bench": bench(), "table": table(),
        "woodpile": woodpile(25), "log_stack": log_stack(26), "crate": crate(27), "barrel": barrel(28), "sacks": sacks(29), "cart": cart(30),
        "hay_bale": hay("bale", 31), "hay_pole": hay("pole", 32), "trough": trough(33), "well": well(34),
        "stall_red": stall(35, [(0.55, 0.09, 0.07), (0.9, 0.86, 0.76)]), "stall_blue": stall(36, [(0.13, 0.25, 0.42), (0.9, 0.86, 0.76)]),
        "tent_green": tent(37, (0.36, 0.42, 0.26)), "tent_canvas": tent(38, (0.86, 0.78, 0.6)), "campfire": campfire(39),
        "beehives": beehives(40), "cairn": cairn(41), "scarecrow": scarecrow(42),
    }
    return out


def textures(folder, size=1024):
    """Wood, plaster, straw and cloth, that repeat: a colour and a normal each."""
    from PIL import Image

    folder.mkdir(parents=True, exist_ok=True)

    def noise(cells_u, cells_v, seed, octaves=5, gain=0.55):
        rng = np.random.default_rng(seed)
        total, weight, out = 0.0, 1.0, np.zeros((size, size))
        for octave in range(octaves):
            nu, nv = cells_u << octave, cells_v << octave
            if nu > size or nv > size:
                break
            grid = rng.uniform(0, 1, (nv, nu))

            def axis(n):
                at = np.arange(size) * n / size
                i = at.astype(int)
                t = at - i
                return i % n, (i + 1) % n, t * t * (3 - 2 * t)

            (a, b, tx), (c, d, ty) = axis(nu), axis(nv)
            top = grid[np.ix_(c, a)] * (1 - tx) + grid[np.ix_(c, b)] * tx
            low = grid[np.ix_(d, a)] * (1 - tx) + grid[np.ix_(d, b)] * tx
            out += (top * (1 - ty[:, None]) + low * ty[:, None]) * weight
            total += weight
            weight *= gain
        return out / total

    def save(name, color, height, bump):
        Image.fromarray((np.clip(color, 0, 1) * 255).astype(np.uint8)).save(folder / f"{name}.jpg", quality=90)
        dx = (np.roll(height, -1, 1) - np.roll(height, 1, 1)) * bump
        dy = (np.roll(height, -1, 0) - np.roll(height, 1, 0)) * bump
        n = np.stack([-dx, dy, np.ones_like(height)], -1)
        n /= np.linalg.norm(n, axis=-1, keepdims=True)
        Image.fromarray(((n * 0.5 + 0.5) * 255).astype(np.uint8)).save(folder / f"{name}_normal.jpg", quality=92, subsampling=0)

    mix = lambda a, b, t: np.asarray(a) * (1 - t[..., None]) + np.asarray(b) * t[..., None]
    v = np.arange(size)[:, None] / size

    # Wood: eight boards, one over the other, each with its own grain; the grain runs along U.
    rng = np.random.default_rng(3)
    band = np.minimum((v * BANDS).astype(int), BANDS - 1)
    warp, fine, fibres = noise(2, 4, 11, 4), noise(6, 128, 12, 3), noise(3, 256, 13, 2, 0.8)
    rings = 0.5 + 0.5 * np.sin((v * BANDS % 1 * rng.uniform(3, 9, BANDS)[band] + warp * rng.uniform(3, 7, BANDS)[band] + rng.uniform(0, 9, BANDS)[band]) * math.tau)
    grain = 0.5 * fine + 0.3 * rings + 0.2 * fibres
    cracks = np.clip((noise(3, 128, 14, 2) - 0.74) * 9, 0, 1)
    tone = rng.uniform(0.86, 1.1, BANDS)[band]
    color = mix((0.44, 0.35, 0.27), (0.80, 0.70, 0.58), np.clip(grain * 1.25 - 0.1, 0, 1)) * tone[..., None] * (1 - 0.6 * cracks[..., None])
    save("wood", color, grain * 0.5 + fibres * 0.5 - cracks * 1.2, 3.0)

    rough, big = noise(24, 24, 21, 6, 0.65), noise(3, 3, 22, 5)
    save("plaster", mix((0.80, 0.77, 0.72), (0.97, 0.96, 0.94), np.clip(rough * 0.55 + big * 0.75 - 0.15, 0, 1)), rough, 3.5)

    # Straw: many short stalks, one over the other.
    height, shade = np.zeros((size, size)), np.zeros((size, size))
    rng = np.random.default_rng(5)
    count = 26000
    at, angle, length = rng.uniform(0, size, (count, 2)), rng.normal(0, 0.55, count) + np.where(rng.random(count) < 0.2, 1.4, 0.0), rng.uniform(30, 110, count)
    order = np.linspace(0.1, 1.0, count)
    for k in range(count):
        t = np.arange(0, length[k])
        x, y = (at[k, 0] + t * math.cos(angle[k])).astype(int) % size, (at[k, 1] + t * math.sin(angle[k])).astype(int) % size
        value = rng.uniform(0.35, 1.0)
        for wide, dim in ((0, 1.0), (1, 0.82), (-1, 0.7)):
            height[(y + wide) % size, x], shade[(y + wide) % size, x] = order[k] * dim, value * dim * (0.45 + 0.55 * order[k])
    save("straw", mix((0.24, 0.17, 0.08), (0.88, 0.75, 0.46), shade), height, 1.6)

    u = np.arange(size)[None, :] / size
    weave = 0.5 + 0.25 * np.sin(u * math.tau * 128) * np.sign(np.sin(v * math.tau * 64)) + 0.25 * np.sin(v * math.tau * 128)
    folds = noise(4, 4, 31, 5)
    save("cloth", mix((0.72, 0.70, 0.67), (0.98, 0.97, 0.95), np.clip(weave * 0.4 + folds * 0.7, 0, 1)), weave * 0.6 + folds * 3, 1.2)


def write_all(folder: Path):
    models = everything()
    for name, model in models.items():
        model.write(folder / f"{name}.gltf")
    textures(folder / "textures")
    size = sum(file.stat().st_size for file in folder.rglob("*") if file.is_file())
    print(f"{len(models)} models, {sum(m.count() for m in models.values()):,} triangles, {size / 1e6:.1f} MB")
    return models


if __name__ == "__main__":
    import sys

    made = write_all(Path(sys.argv[1]))
    for name, model in made.items():
        low, high = model.bounds()
        print(f"{name:20} {model.count():7,} triangles  {np.round(high - low, 1)}  {np.round(low, 1)}")
