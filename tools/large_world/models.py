"""The models of the test world: a city made of pieces, houses, street furniture, trees and
rocks. Made here (CC0), low poly but not trivial: the walls of a building have their windows.

Written as glTF wants them, Y up and metres; the import turns them (docs/axes.md).
"""
import json
import math
import random
import struct
from pathlib import Path

import numpy as np


class Model:
    """Triangles by material, flat faces, texture coordinates in metres."""

    def __init__(self):
        self.materials = {}
        self.triangles = {}

    def material(self, name, color, roughness=0.9, metallic=0.0, emissive=None, texture=None):
        self.materials[name] = dict(color=color, roughness=roughness, metallic=metallic, emissive=emissive, texture=texture)
        self.triangles.setdefault(name, [])
        return name

    def face(self, material, *corners):
        """A flat polygon, its corners counterclockwise from outside."""
        points = [tuple(map(float, c)) for c in corners]
        into = self.triangles[material]
        for i in range(1, len(points) - 1):
            into.append((points[0], points[i], points[i + 1]))

    def box(self, material, low, high, bottom=True):
        (x0, y0, z0), (x1, y1, z1) = low, high
        self.face(material, (x0, y0, z1), (x1, y0, z1), (x1, y1, z1), (x0, y1, z1))
        self.face(material, (x1, y0, z0), (x0, y0, z0), (x0, y1, z0), (x1, y1, z0))
        self.face(material, (x1, y0, z1), (x1, y0, z0), (x1, y1, z0), (x1, y1, z1))
        self.face(material, (x0, y0, z0), (x0, y0, z1), (x0, y1, z1), (x0, y1, z0))
        self.face(material, (x0, y1, z1), (x1, y1, z1), (x1, y1, z0), (x0, y1, z0))
        if bottom:
            self.face(material, (x0, y0, z0), (x1, y0, z0), (x1, y0, z1), (x0, y0, z1))

    def tube(self, material, center, radius, low, high, sides=8, top=None, axis="y"):
        """A cylinder, or a cone if `top` (the radius up there) says so."""
        top = radius if top is None else top

        def at(r, a, h):
            x, y, z = r * math.cos(a), h, r * math.sin(a)
            return (center[0] + x, center[1] + y, center[2] + z) if axis == "y" else (center[0] + y, center[1] + x, center[2] + z)

        flip = axis != "y"
        for i in range(sides):
            a, b = math.tau * i / sides, math.tau * (i + 1) / sides
            quads = [[at(radius, b, low), at(radius, a, low), at(top, a, high), at(top, b, high)]]
            if top > 0:
                quads.append([at(0, 0, high), at(top, b, high), at(top, a, high)])
            quads.append([at(0, 0, low), at(radius, a, low), at(radius, b, low)])
            for quad in quads:
                self.face(material, *(reversed(quad) if flip else quad))

    def blob(self, material, center, size, rng, rough=0.18, rings=5, sides=8):
        """A lumpy ball: rocks and crowns."""
        rows = []
        for i in range(rings + 1):
            v = math.pi * i / rings
            row = []
            for j in range(sides):
                a = math.tau * j / sides
                r = 1 + rng.uniform(-rough, rough) if 0 < i < rings else 1.0
                row.append((
                    center[0] + size[0] * r * math.sin(v) * math.cos(a),
                    center[1] - size[1] * r * math.cos(v),
                    center[2] + size[2] * r * math.sin(v) * math.sin(a),
                ))
            rows.append(row)
        for i in range(rings):
            for j in range(sides):
                k = (j + 1) % sides
                low, high = rows[i], rows[i + 1]
                if i > 0:
                    self.face(material, low[k], low[j], high[j])
                if i < rings - 1:
                    self.face(material, low[k], high[j], high[k])

    def count(self):
        return sum(map(len, self.triangles.values()))

    def write(self, path, textures="../textures"):
        blob, views, accessors, primitives, materials, images = b"", [], [], [], [], []
        for name, triangles in self.triangles.items():
            if not triangles:
                continue
            corners = np.array(triangles, dtype=np.float32)
            normals = np.cross(corners[:, 1] - corners[:, 0], corners[:, 2] - corners[:, 0])
            lengths = np.linalg.norm(normals, axis=1, keepdims=True)
            keep = lengths[:, 0] > 1e-9
            corners, normals = corners[keep], (normals / np.maximum(lengths, 1e-9))[keep]
            # The texture as if it were painted from the side the face looks at.
            axis = np.abs(normals).argmax(1)
            u = np.where((axis == 0)[:, None], corners[:, :, 2], corners[:, :, 0])
            v = np.where((axis == 1)[:, None], corners[:, :, 2], -corners[:, :, 1])
            uvs = np.stack([u, v], -1).reshape(-1, 2).astype(np.float32) / 3.0
            normals = np.repeat(normals, 3, axis=0).astype(np.float32)
            positions = corners.reshape(-1, 3).astype(np.float32)
            attributes = {}
            data = self.materials[name]
            columns = [("POSITION", positions, "VEC3"), ("NORMAL", normals, "VEC3")]
            if data["texture"]:
                columns.append(("TEXCOORD_0", uvs, "VEC2"))
            for key, values, kind in columns:
                views.append(dict(buffer=0, byteOffset=len(blob), byteLength=values.nbytes, target=34962))
                accessor = dict(bufferView=len(views) - 1, componentType=5126, count=len(values), type=kind)
                if key == "POSITION":
                    accessor.update(min=values.min(0).tolist(), max=values.max(0).tolist())
                accessors.append(accessor)
                attributes[key] = len(accessors) - 1
                blob += values.tobytes()
            surface = dict(baseColorFactor=[*data["color"], 1.0], metallicFactor=data["metallic"], roughnessFactor=data["roughness"])
            material = dict(name=name, pbrMetallicRoughness=surface)
            if data["texture"]:
                for suffix, into, key in (("", surface, "baseColorTexture"), ("_normal", material, "normalTexture")):
                    uri = f"{textures}/{data['texture']}{suffix}.png"
                    if uri not in images:
                        images.append(uri)
                    into[key] = dict(index=images.index(uri))
            if data["emissive"]:
                material["emissiveFactor"] = list(data["emissive"])
            materials.append(material)
            primitives.append(dict(attributes=attributes, material=len(materials) - 1))
        document = dict(
            asset=dict(version="2.0", generator="OxideEngine tools/large_world", copyright="CC0"),
            scene=0, scenes=[dict(nodes=[0])], nodes=[dict(name=path.stem, mesh=0)],
            meshes=[dict(name=path.stem, primitives=primitives)],
            materials=materials, accessors=accessors, bufferViews=views,
            buffers=[dict(byteLength=len(blob), uri=f"{path.stem}.bin")],
        )
        if images:
            document["images"] = [dict(uri=uri) for uri in images]
            document["samplers"] = [dict(magFilter=9729, minFilter=9987, wrapS=10497, wrapT=10497)]
            document["textures"] = [dict(source=i, sampler=0) for i in range(len(images))]
        path.parent.mkdir(parents=True, exist_ok=True)
        path.with_suffix(".bin").write_bytes(blob)
        path.write_text(json.dumps(document, separators=(",", ":")))


GLASS = dict(color=(0.03, 0.05, 0.07), roughness=0.08, metallic=0.4)
FACADES = [("brick", (0.55, 0.3, 0.22)), ("concrete", (0.6, 0.6, 0.58)), ("plaster", (0.72, 0.66, 0.52)), ("stone", (0.5, 0.48, 0.44))]


def facade(m, wall, glass, frame, origin, along, out, width, floors, storey=3.2, ground=4.2):
    """One side of a building: a wall with its windows set in it."""
    bays = max(1, int(width // 3.0))
    bay = width / bays
    origin, along, out = np.array(origin, float), np.array(along, float), np.array(out, float)
    up = np.array([0.0, 1.0, 0.0])

    def at(s, h, depth=0.0):
        return tuple(origin + along * s + up * h - out * depth)

    base = 0.0
    for floor in range(floors):
        height = ground if floor == 0 else storey
        for i in range(bays):
            s0, s1 = i * bay, (i + 1) * bay
            margin = 0.18 if floor == 0 else 0.28
            w0, w1 = s0 + bay * margin, s1 - bay * margin
            h0, h1 = base + (0.5 if floor == 0 else 0.95), base + height - 0.55
            top = base + height
            m.face(wall, at(s0, base), at(s1, base), at(s1, h0), at(s0, h0))
            m.face(wall, at(s0, h1), at(s1, h1), at(s1, top), at(s0, top))
            m.face(wall, at(s0, h0), at(w0, h0), at(w0, h1), at(s0, h1))
            m.face(wall, at(w1, h0), at(s1, h0), at(s1, h1), at(w1, h1))
            d = 0.22
            m.face(frame, at(w0, h0), at(w1, h0), at(w1, h0, d), at(w0, h0, d))
            m.face(frame, at(w0, h1, d), at(w1, h1, d), at(w1, h1), at(w0, h1))
            m.face(frame, at(w0, h0), at(w0, h0, d), at(w0, h1, d), at(w0, h1))
            m.face(frame, at(w1, h0, d), at(w1, h0), at(w1, h1), at(w1, h1, d))
            m.face(glass, at(w0, h0, d), at(w1, h0, d), at(w1, h1, d), at(w0, h1, d))
        base += height
    return base


def building(seed, width, depth, floors):
    m = Model()
    texture, color = FACADES[seed % len(FACADES)]
    wall, glass = m.material("Wall", color, texture=texture), m.material("Glass", **GLASS)
    frame, roof = m.material("Frame", (0.2, 0.2, 0.21), 0.6), m.material("Roof", (0.16, 0.16, 0.17), 0.95)
    w, d = width / 2, depth / 2
    top = 0.0
    for origin, along, out, length in (
        ((-w, 0, d), (1, 0, 0), (0, 0, 1), width),
        ((w, 0, -d), (-1, 0, 0), (0, 0, -1), width),
        ((w, 0, d), (0, 0, -1), (1, 0, 0), depth),
        ((-w, 0, -d), (0, 0, 1), (-1, 0, 0), depth),
    ):
        top = facade(m, wall, glass, frame, origin, along, out, length, floors)
    m.face(roof, (-w, top, d), (w, top, d), (w, top, -d), (-w, top, -d))
    for low, high in (((-w, top, d - 0.3), (w, top + 0.8, d)), ((-w, top, -d), (w, top + 0.8, -d + 0.3)), ((-w, top, -d + 0.3), (-w + 0.3, top + 0.8, d - 0.3)), ((w - 0.3, top, -d + 0.3), (w, top + 0.8, d - 0.3))):
        m.box(wall, low, high, bottom=False)
    rng = random.Random(seed)
    for _ in range(3):
        x, z, s = rng.uniform(-w + 2, w - 2), rng.uniform(-d + 2, d - 2), rng.uniform(0.7, 1.6)
        m.box(frame, (x - s, top, z - s), (x + s, top + rng.uniform(0.8, 2.2), z + s), bottom=False)
    return m


def house(seed, width, depth):
    m = Model()
    texture, color = FACADES[(seed + 2) % len(FACADES)]
    wall, glass = m.material("Wall", color, texture=texture), m.material("Glass", **GLASS)
    frame, roof = m.material("Frame", (0.5, 0.46, 0.4), 0.7), m.material("Roof", (0.36, 0.13, 0.08), 0.9, texture="tiles")
    w, d, top = width / 2, depth / 2, 0.0
    for origin, along, out, length in (
        ((-w, 0, d), (1, 0, 0), (0, 0, 1), width), ((w, 0, -d), (-1, 0, 0), (0, 0, -1), width),
        ((w, 0, d), (0, 0, -1), (1, 0, 0), depth), ((-w, 0, -d), (0, 0, 1), (-1, 0, 0), depth),
    ):
        top = facade(m, wall, glass, frame, origin, along, out, length, 2, storey=2.8, ground=3.0)
    ridge, over = top + depth * 0.32, 0.5
    m.face(roof, (-w - over, top - 0.25, d + over), (w + over, top - 0.25, d + over), (w + over, ridge, 0), (-w - over, ridge, 0))
    m.face(roof, (w + over, top - 0.25, -d - over), (-w - over, top - 0.25, -d - over), (-w - over, ridge, 0), (w + over, ridge, 0))
    m.face(wall, (w, top, d), (w, top, -d), (w, ridge, 0))
    m.face(wall, (-w, top, -d), (-w, top, d), (-w, ridge, 0))
    m.box(frame, (w * 0.4, top, -0.5), (w * 0.4 + 0.9, ridge + 1.0, 0.4), bottom=False)
    return m


STEEL, DARK, WOOD = (0.32, 0.33, 0.35), (0.06, 0.065, 0.07), (0.33, 0.2, 0.1)


def prop(kind, seed=0):
    m, rng = Model(), random.Random(seed)
    if kind == "street_lamp":
        s = m.material("Steel", DARK, 0.5, 0.6)
        lamp = m.material("Light", (0.9, 0.85, 0.7), 0.4, emissive=(1.0, 0.85, 0.6))
        m.tube(s, (0, 0, 0), 0.16, 0, 0.5, 8)
        m.tube(s, (0, 0, 0), 0.07, 0.5, 6.2, 8)
        m.box(s, (-0.05, 6.1, -0.05), (1.7, 6.2, 0.05))
        m.box(lamp, (1.1, 6.02, -0.14), (1.75, 6.1, 0.14))
    elif kind == "bench":
        w, s = m.material("Wood", WOOD, 0.8, texture="planks"), m.material("Steel", DARK, 0.5, 0.6)
        for z in (-0.2, -0.05, 0.1):
            m.box(w, (-0.9, 0.42, z), (0.9, 0.47, z + 0.12))
        for y in (0.6, 0.76):
            m.box(w, (-0.9, y, -0.26), (0.9, y + 0.12, -0.21))
        for x in (-0.75, 0.7):
            m.box(s, (x, 0, -0.26), (x + 0.05, 0.42, 0.2))
            m.box(s, (x, 0.42, -0.26), (x + 0.05, 0.9, -0.22))
    elif kind == "bin":
        s = m.material("Green", (0.05, 0.16, 0.08), 0.6)
        m.tube(s, (0, 0, 0), 0.24, 0, 0.8, 10, 0.29)
        m.tube(s, (0, 0, 0), 0.31, 0.8, 0.9, 10, 0.2)
    elif kind == "hydrant":
        r = m.material("Red", (0.55, 0.03, 0.02), 0.45)
        m.tube(r, (0, 0, 0), 0.16, 0, 0.08, 8)
        m.tube(r, (0, 0, 0), 0.11, 0.08, 0.6, 8)
        m.tube(r, (0, 0, 0), 0.13, 0.6, 0.78, 8, 0.03)
        m.tube(r, (0, 0.45, 0), 0.06, -0.2, 0.2, 6, axis="x")
    elif kind == "crate":
        w = m.material("Wood", WOOD, 0.85, texture="planks")
        m.box(w, (-0.46, 0.02, -0.46), (0.46, 0.94, 0.46))
        for x in (-0.5, 0.42):
            for z in (-0.5, 0.42):
                m.box(w, (x, 0, z), (x + 0.08, 0.96, z + 0.08))
        for y in (0.0, 0.88):
            for a, b in (((-0.42, y, -0.5), (0.42, y + 0.08, -0.42)), ((-0.42, y, 0.42), (0.42, y + 0.08, 0.5)), ((-0.5, y, -0.42), (-0.42, y + 0.08, 0.42)), ((0.42, y, -0.42), (0.5, y + 0.08, 0.42))):
                m.box(w, a, b)
    elif kind == "barrel":
        s = m.material("Paint", [(0.05, 0.12, 0.3), (0.5, 0.2, 0.02), (0.12, 0.25, 0.1)][seed % 3], 0.5, 0.3)
        m.tube(s, (0, 0, 0), 0.29, 0, 0.88, 14)
        for y in (0.0, 0.29, 0.58, 0.84):
            m.tube(s, (0, 0, 0), 0.31, y, y + 0.04, 14)
    elif kind == "barrier":
        c = m.material("Concrete", (0.55, 0.55, 0.52), texture="concrete")
        profile = [(-0.3, 0), (-0.3, 0.1), (-0.12, 0.35), (-0.08, 0.85), (0.08, 0.85), (0.12, 0.35), (0.3, 0.1), (0.3, 0)]
        for (z0, y0), (z1, y1) in zip(profile, profile[1:]):
            m.face(c, (-1.5, y1, z1), (-1.5, y0, z0), (1.5, y0, z0), (1.5, y1, z1))
        m.face(c, *[(1.5, y, -z) for z, y in profile])
        m.face(c, *[(-1.5, y, z) for z, y in profile])
    elif kind == "sign":
        s, f = m.material("Steel", STEEL, 0.4, 0.8), m.material("Face", [(0.6, 0.02, 0.02), (0.02, 0.1, 0.5), (0.7, 0.5, 0.02)][seed % 3], 0.4)
        m.tube(s, (0, 0, 0), 0.035, 0, 2.6, 6)
        m.tube(f, (0, 2.3, 0.05), 0.32, -0.015, 0.015, 8 if seed % 3 else 12)
        m.box(f, (-0.32, 2.0, 0.035), (0.32, 2.6, 0.06))
    elif kind == "car":
        paint = m.material("Paint", [(0.4, 0.02, 0.02), (0.03, 0.07, 0.25), (0.6, 0.6, 0.62), (0.03, 0.03, 0.035), (0.35, 0.3, 0.05)][seed % 5], 0.25, 0.5)
        glass, rubber = m.material("Glass", **GLASS), m.material("Rubber", (0.02, 0.02, 0.02), 0.95)
        rim, light = m.material("Rim", STEEL, 0.3, 0.9), m.material("Lights", (0.8, 0.8, 0.75), 0.2, emissive=(0.4, 0.4, 0.35))
        side = [(-2.1, 0.35), (2.1, 0.35), (2.15, 0.7), (1.15, 0.92), (0.45, 1.42), (-1.2, 1.45), (-1.95, 0.95), (-2.15, 0.85)]
        m.face(paint, *[(x, y, 0.85) for x, y in side])
        m.face(paint, *[(x, y, -0.85) for x, y in reversed(side)])
        for i, ((x0, y0), (x1, y1)) in enumerate(zip(side, side[1:] + side[:1])):
            m.face(glass if i in (3, 5) else paint, (x0, y0, 0.85), (x0, y0, -0.85), (x1, y1, -0.85), (x1, y1, 0.85))
        for z, turn in ((0.86, 1), (-0.86, -1)):
            window = [(-1.1, 0.98), (0.95, 0.96), (0.38, 1.36), (-1.05, 1.38)]
            m.face(glass, *[(x, y, z) for x, y in (window if turn > 0 else reversed(window))])
        for x in (-1.35, 1.35):
            for z in (-0.78, 0.78):
                for i in range(12):
                    a, b = math.tau * i / 12, math.tau * (i + 1) / 12
                    p = lambda r, t, w: (x + r * math.cos(t), 0.34 + r * math.sin(t), z + w)
                    m.face(rubber, p(0.34, a, 0.12), p(0.34, a, -0.12), p(0.34, b, -0.12), p(0.34, b, 0.12))
                    for w, order in ((0.12, 1), (-0.12, -1)):
                        ring = [p(0.2, a, w), p(0.34, a, w), p(0.34, b, w), p(0.2, b, w)]
                        disc = [p(0, 0, w), p(0.2, a, w), p(0.2, b, w)]
                        m.face(rubber, *(ring if order > 0 else reversed(ring)))
                        m.face(rim, *(disc if order > 0 else reversed(disc)))
        for z in (-0.65, 0.45):
            m.box(light, (2.12, 0.55, z), (2.18, 0.68, z + 0.2))
    elif kind == "fence":
        w = m.material("Wood", (0.55, 0.52, 0.46), 0.85, texture="planks")
        for i in range(16):
            x = -1.5 + i * 0.1875
            m.box(w, (x + 0.02, 0.05, -0.015), (x + 0.16, 1.05 + 0.05 * (i % 2), 0.015))
        for y in (0.3, 0.8):
            m.box(w, (-1.5, y, -0.05), (1.5, y + 0.08, -0.015))
    elif kind == "planter":
        c, g = m.material("Concrete", (0.5, 0.48, 0.45), texture="concrete"), m.material("Leaves", (0.05, 0.14, 0.04), 1.0)
        m.box(c, (-0.8, 0, -0.4), (0.8, 0.55, 0.4))
        for x in (-0.5, 0.0, 0.5):
            m.blob(g, (x, 0.75, 0), (0.33, 0.33, 0.33), rng)
    elif kind == "dumpster":
        s, k = m.material("Paint", (0.04, 0.16, 0.12), 0.6, 0.2), m.material("Lid", DARK, 0.7)
        m.box(s, (-0.95, 0.15, -0.6), (0.95, 1.2, 0.6))
        m.box(k, (-1.0, 1.2, -0.65), (1.0, 1.28, 0.65))
        for x in (-0.8, 0.65):
            m.box(k, (x, 0, -0.5), (x + 0.15, 0.15, 0.5))
    elif kind == "kiosk":
        p, g, r = m.material("Paint", (0.05, 0.12, 0.1), 0.5), m.material("Glass", **GLASS), m.material("Roof", (0.4, 0.38, 0.1), 0.6)
        m.box(p, (-1.4, 0, -1.0), (1.4, 1.0, 1.0))
        m.box(g, (-1.35, 1.0, -0.95), (1.35, 2.2, 0.95))
        m.box(r, (-1.8, 2.2, -1.4), (1.8, 2.45, 1.4))
    elif kind == "bus_stop":
        s, g = m.material("Steel", STEEL, 0.4, 0.8), m.material("Glass", **GLASS)
        for x in (-1.9, 1.85):
            for z in (-0.7, 0.6):
                m.box(s, (x, 0, z), (x + 0.06, 2.4, z + 0.06))
        m.box(s, (-2.0, 2.4, -0.8), (2.0, 2.5, 0.8))
        m.box(g, (-1.85, 0.3, -0.69), (1.85, 2.2, -0.66))
        m.box(s, (-1.2, 0.42, -0.5), (1.2, 0.48, -0.15))
    elif kind == "container":
        p = m.material("Paint", [(0.4, 0.1, 0.04), (0.04, 0.16, 0.34), (0.1, 0.24, 0.1)][seed % 3], 0.6, 0.3)
        m.box(p, (-3.0, 0, -1.2), (3.0, 2.55, 1.2))
        for i in range(24):
            x = -2.9 + i * 0.25
            for z0, z1 in ((1.2, 1.24), (-1.24, -1.2)):
                m.box(p, (x, 0.1, z0), (x + 0.12, 2.45, z1), bottom=False)
    elif kind == "sidewalk":
        c = m.material("Concrete", (0.46, 0.45, 0.43), texture="concrete")
        m.box(c, (-40, -1.0, -40), (40, 0.15, 40))
    elif kind == "road":
        a, p = m.material("Asphalt", (0.09, 0.09, 0.095), texture="asphalt"), m.material("Paint", (0.7, 0.7, 0.66), 0.7)
        m.box(a, (-48, -1.0, -8), (48, 0.02, 8), bottom=False)
        for i in range(12):
            m.face(p, (-46 + i * 8, 0.03, 0.08), (-42 + i * 8, 0.03, 0.08), (-42 + i * 8, 0.03, -0.08), (-46 + i * 8, 0.03, -0.08))
    else:
        raise ValueError(kind)
    return m


def tree(seed, conifer):
    m, rng = Model(), random.Random(seed)
    bark = m.material("Bark", (0.13, 0.08, 0.045), 0.95, texture="bark")
    leaves = m.material("Leaves", (0.03, 0.09, 0.035) if conifer else (0.07, 0.17, 0.035), 1.0)
    if conifer:
        height = rng.uniform(8, 13)
        m.tube(bark, (0, 0, 0), 0.22, 0, height * 0.6, 8, 0.1)
        for i in range(6):
            y, r = height * (0.18 + i * 0.13), (1 - i / 7) * height * 0.2
            m.tube(leaves, (0, 0, 0), r, y, y + height * 0.2, 12, 0.02)
    else:
        height = rng.uniform(6, 10)
        m.tube(bark, (0, 0, 0), 0.24, 0, height * 0.5, 8, 0.14)
        for i in range(7):
            a, r = math.tau * i / 6, height * (0.0 if i == 6 else 0.17)
            size = height * rng.uniform(0.15, 0.21)
            m.blob(leaves, (r * math.cos(a), height * (0.85 if i == 6 else rng.uniform(0.58, 0.72)), r * math.sin(a)), (size, size * 0.85, size), rng, 0.14, 6, 10)
    return m


def nature(kind, seed):
    m, rng = Model(), random.Random(seed)
    if kind == "rock":
        s = m.material("Rock", (0.3, 0.29, 0.27), 0.95, texture="stone")
        size = [(0.5, 0.35, 0.4), (1.1, 0.7, 0.9), (2.2, 1.5, 1.8), (4.0, 3.2, 3.4)][seed % 4]
        m.blob(s, (0, size[1] * 0.55, 0), size, rng, 0.22, 7, 12)
    elif kind == "bush":
        g = m.material("Leaves", (0.05, 0.13, 0.03), 1.0)
        for _ in range(4):
            size = rng.uniform(0.35, 0.6)
            m.blob(g, (rng.uniform(-0.5, 0.5), size * 0.8, rng.uniform(-0.5, 0.5)), (size, size, size), rng, 0.2)
    elif kind == "log":
        b = m.material("Bark", (0.13, 0.08, 0.045), 0.95, texture="bark")
        m.tube(b, (0, 0.28, 0), 0.28, -1.9, 1.9, 10, 0.23, axis="x")
    return m


def everything():
    """Every model of the world, by its path in Content without the extension."""
    out = {}
    sizes = [(14, 12, 4), (18, 14, 5), (22, 16, 7), (16, 16, 9), (24, 14, 6), (12, 12, 3), (20, 18, 11), (28, 16, 8), (15, 13, 6), (18, 18, 14), (26, 20, 5), (13, 15, 7)]
    for i, (w, d, floors) in enumerate(sizes):
        out[f"buildings/building_{i:02}"] = building(i, w, d, floors)
    for i, (w, d) in enumerate([(10, 8), (12, 8), (9, 9), (13, 9), (11, 10), (8, 8)]):
        out[f"houses/house_{i:02}"] = house(i, w, d)
    for kind, variants in dict(street_lamp=1, bench=1, bin=1, hydrant=1, crate=1, barrel=3, barrier=1, sign=3, car=5, fence=1, planter=1, dumpster=1, kiosk=1, bus_stop=1, container=3, sidewalk=1, road=1).items():
        for i in range(variants):
            out[f"props/{kind}" + (f"_{i}" if variants > 1 else "")] = prop(kind, i)
    for i in range(6):
        out[f"nature/tree_{i}"] = tree(i, conifer=i % 2 == 0)
    for i in range(4):
        out[f"nature/rock_{i}"] = nature("rock", i)
    for i in range(2):
        out[f"nature/bush_{i}"] = nature("bush", i)
    out["nature/log"] = nature("log", 0)
    return out


def textures(folder, size=1024):
    """Colour and normal of the surfaces, that repeat."""
    from PIL import Image

    folder.mkdir(parents=True, exist_ok=True)

    def noise(cells, seed, octaves=5, gain=0.55):
        rng = np.random.default_rng(seed)
        total, weight, out = 0.0, 1.0, np.zeros((size, size))
        for octave in range(octaves):
            n = cells << octave
            if n > size:
                break
            grid = rng.uniform(0, 1, (n, n))
            at = np.arange(size) * n / size
            i = at.astype(int)
            t = at - i
            t = t * t * (3 - 2 * t)
            a, b = i % n, (i + 1) % n
            ty, tx = t[:, None], t[None, :]
            top = grid[np.ix_(a, a)] * (1 - tx) + grid[np.ix_(a, b)] * tx
            low = grid[np.ix_(b, a)] * (1 - tx) + grid[np.ix_(b, b)] * tx
            out += (top * (1 - ty) + low * ty) * weight
            total += weight
            weight *= gain
        return out / total

    def rows(count, per_row, joint, shift):
        """Blocks laid in rows: how far a texel is from the joints, and which block it is in."""
        y, x = np.mgrid[0:size, 0:size] / size
        row = np.floor(y * count)
        along = x * per_row + shift * (row % 2)
        block = np.floor(along) % per_row + row * per_row
        dx, dy = np.minimum(along % 1, 1 - along % 1) / per_row, np.minimum(y * count % 1, 1 - y * count % 1) / count
        return np.clip(np.minimum(dx, dy) / joint, 0, 1), block.astype(int)

    def save(name, height, shade, bump):
        color = np.clip(shade, 0, 1)
        Image.fromarray((np.repeat(color[..., None], 3, 2) * 255).astype(np.uint8)).save(folder / f"{name}.png")
        dx = (np.roll(height, -1, 1) - np.roll(height, 1, 1)) * bump
        dy = (np.roll(height, -1, 0) - np.roll(height, 1, 0)) * bump
        n = np.stack([-dx, dy, np.ones_like(height)], -1)
        n /= np.linalg.norm(n, axis=-1, keepdims=True)
        Image.fromarray(((n * 0.5 + 0.5) * 255).astype(np.uint8)).save(folder / f"{name}_normal.png")

    fine = noise(16, 1)
    for name, count, per_row, joint, shift, tone in (("brick", 40, 12, 0.003, 0.5, 0.35), ("stone", 8, 5, 0.006, 0.5, 0.3), ("tiles", 16, 12, 0.004, 0.5, 0.3), ("planks", 12, 1, 0.003, 0.0, 0.35)):
        flat, block = rows(count, per_row, joint, shift)
        tint = np.random.default_rng(count).uniform(1 - tone, 1, count * per_row + per_row)[block]
        save(name, flat + fine * 0.3, (0.45 + 0.55 * flat) * tint * (0.75 + 0.35 * fine), 5)
    for name, cells, seed, low, bump in (("concrete", 6, 2, 0.7, 3), ("plaster", 10, 3, 0.8, 3), ("asphalt", 64, 4, 0.55, 6), ("bark", 24, 5, 0.45, 9)):
        h = noise(cells, seed)
        h = (h - h.min()) / (h.max() - h.min())
        save(name, h, low + (1 - low) * h, bump)


def write_all(content: Path):
    models = everything()
    for path, model in models.items():
        model.write(content / f"{path}.gltf")
    textures(content / "textures")
    print(f"{len(models)} models, {sum(m.count() for m in models.values())} triangles")
    return {path: model.count() for path, model in models.items()}
