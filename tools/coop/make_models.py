"""Makes the models of the Co-op template: low poly, flat shaded, made here (CC0).

usage: python make_models.py <template folder>
Written as glTF wants them, Y up and metres; the import turns them (docs/axes.md).
"""
import json
import math
import random
import struct
import sys
from pathlib import Path

import numpy as np


class Model:
    """Triangles by material, each with its own corners: flat faces."""

    def __init__(self):
        self.materials = {}
        self.triangles = {}

    def material(self, name, color, roughness=0.95, emissive=None, two_sided=False):
        self.materials[name] = dict(color=color, roughness=roughness, emissive=emissive, two_sided=two_sided)
        self.triangles.setdefault(name, [])
        return name

    def add(self, material, *corners):
        """A flat polygon, its corners counterclockwise from outside."""
        points = [np.array(c, float) for c in corners]
        for i in range(1, len(points) - 1):
            self.triangles[material].append((points[0], points[i], points[i + 1]))

    def ring(self, radius, height, sides, center=(0.0, 0.0), turn=0.0, jitter=0.0, rng=None):
        out = []
        for i in range(sides):
            a = turn + math.tau * i / sides
            r = radius * (1 + (rng.uniform(-jitter, jitter) if rng else 0))
            y = height + (rng.uniform(-jitter, jitter) * radius * 0.5 if rng else 0)
            out.append((center[0] + r * math.cos(a), y, center[1] + r * math.sin(a)))
        return out

    def skin(self, material, low, high):
        """The sides between two rings of the same number of corners."""
        n = len(low)
        for i in range(n):
            j = (i + 1) % n
            self.add(material, low[i], high[i], high[j], low[j])

    def fan(self, material, ring, tip, up=True):
        n = len(ring)
        for i in range(n):
            j = (i + 1) % n
            if up:
                self.add(material, ring[i], tip, ring[j])
            else:
                self.add(material, ring[j], tip, ring[i])

    def moved(self, other, matrix):
        """Another model put into this one."""
        for name, data in other.materials.items():
            self.materials[name] = data
            into = self.triangles.setdefault(name, [])
            for triangle in other.triangles[name]:
                into.append(tuple((matrix @ np.append(p, 1.0))[:3] for p in triangle))
        return self

    def write(self, path):
        blob, views, accessors, primitives, materials = b"", [], [], [], []
        for name, triangles in self.triangles.items():
            if not triangles:
                continue
            positions = np.array([p for t in triangles for p in t], dtype=np.float32)
            normals = []
            for a, b, c in triangles:
                n = np.cross(b - a, c - a)
                n = n / max(np.linalg.norm(n), 1e-9)
                normals += [n, n, n]
            normals = np.array(normals, dtype=np.float32)
            attributes = {}
            for key, data in (("POSITION", positions), ("NORMAL", normals)):
                views.append(dict(buffer=0, byteOffset=len(blob), byteLength=data.nbytes, target=34962))
                accessor = dict(bufferView=len(views) - 1, componentType=5126, count=len(data), type="VEC3")
                if key == "POSITION":
                    accessor.update(min=data.min(0).tolist(), max=data.max(0).tolist())
                accessors.append(accessor)
                attributes[key] = len(accessors) - 1
                blob += data.tobytes()
            data = self.materials[name]
            material = dict(name=name, pbrMetallicRoughness=dict(baseColorFactor=[*data["color"], 1.0], metallicFactor=0.0, roughnessFactor=data["roughness"]))
            if data["emissive"]:
                strength = max(data["emissive"])
                material["emissiveFactor"] = [e / strength for e in data["emissive"]]
                material["extensions"] = dict(KHR_materials_emissive_strength=dict(emissiveStrength=strength))
            if data["two_sided"]:
                material["doubleSided"] = True
            materials.append(material)
            primitives.append(dict(attributes=attributes, material=len(materials) - 1))
        document = dict(
            asset=dict(version="2.0", generator="OxideEngine tools/coop/make_models.py", copyright="CC0"),
            scene=0, scenes=[dict(nodes=[0])], nodes=[dict(name=path.stem, mesh=0)],
            meshes=[dict(name=path.stem, primitives=primitives)],
            materials=materials, accessors=accessors, bufferViews=views, buffers=[dict(byteLength=len(blob))],
        )
        if any("extensions" in m for m in materials):
            document["extensionsUsed"] = ["KHR_materials_emissive_strength"]
        text = json.dumps(document, separators=(",", ":")).encode()
        text += b" " * (-len(text) % 4)
        blob += b"\0" * (-len(blob) % 4)
        total = 12 + 8 + len(text) + 8 + len(blob)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(struct.pack("<III", 0x46546C67, 2, total) + struct.pack("<II", len(text), 0x4E4F534A) + text + struct.pack("<II", len(blob), 0x004E4942) + blob)
        print(f"{path.name}: {sum(map(len, self.triangles.values()))} triangles, {total} bytes")


def place(x=0.0, y=0.0, z=0.0, turn=0.0, tilt=0.0, roll=0.0, scale=1.0):
    """Tilt around X, then roll around Z, then turn around Y, then move (Y up)."""
    def rotation(axis, angle):
        c, s = math.cos(angle), math.sin(angle)
        m = np.eye(4)
        i, j = [(1, 2), (2, 0), (0, 1)][axis]
        m[i, i], m[i, j], m[j, i], m[j, j] = c, -s, s, c
        return m
    m = rotation(1, turn) @ rotation(2, roll) @ rotation(0, tilt) @ np.diag([scale, scale, scale, 1.0])
    m[:3, 3] = (x, y, z)
    return m


BARK = (0.115, 0.066, 0.036)
CUT = (0.48, 0.31, 0.16)
STONE = (0.2, 0.2, 0.21)


def pine(seed, height, tiers):
    rng = random.Random(seed)
    m = Model()
    bark, needles, tips = m.material("Bark", BARK), m.material("Needles", (0.018, 0.075, 0.035)), m.material("Needles Top", (0.03, 0.115, 0.05))
    # Bare up to here: the camera behind a player stays under the branches.
    bottom = 3.0
    low, high = m.ring(0.24, 0.0, 7), m.ring(0.15, bottom + 0.8, 7)
    m.skin(bark, low, high)
    step = (height - bottom) / (tiers + 0.6)
    for tier in range(tiers):
        radius = height * 0.21 * (1 - tier / (tiers + 0.9))
        y = bottom + step * tier
        ring = m.ring(radius, y, 9, turn=rng.uniform(0, 1), jitter=0.1, rng=rng)
        tip = (rng.uniform(-0.06, 0.06), y + step * 1.75, rng.uniform(-0.06, 0.06))
        material = tips if tier >= tiers - 2 else needles
        m.fan(material, ring, tip)
        m.fan(needles, ring, (0.0, y + step * 0.35, 0.0), up=False)
    return m


def log(length=0.75, radius=0.085, seed=1):
    """Along X, lying on its side at the origin."""
    rng = random.Random(seed)
    m = Model()
    bark, cut = m.material("Bark", (0.16, 0.09, 0.048)), m.material("Cut Wood", CUT)
    standing = Model()
    standing.materials, standing.triangles = m.materials, {bark: [], cut: []}
    low = standing.ring(radius, -length / 2, 8, jitter=0.05, rng=rng)
    high = standing.ring(radius * 0.94, length / 2, 8, jitter=0.05, rng=rng)
    standing.skin(bark, low, high)
    standing.fan(cut, high, (0, length / 2, 0))
    standing.fan(cut, low, (0, -length / 2, 0), up=False)
    return Model().moved(standing, place(roll=math.pi / 2))


def rock(seed, size, flat=0.62, name="Stone", color=STONE):
    rng = random.Random(seed)
    m = Model()
    stone = m.material(name, color)
    rings = []
    for k, (r, y) in enumerate([(0.72, 0.0), (1.0, 0.32), (0.86, 0.72), (0.45, 0.98)]):
        rings.append([(x * rng.uniform(0.86, 1.14) * size, max(0.0, h + rng.uniform(-0.05, 0.05)) * size * flat, z * rng.uniform(0.86, 1.14) * size) for x, h, z in m.ring(r, y, 7, turn=0.3 * k)])
    for low, high in zip(rings, rings[1:]):
        m.skin(stone, low, high)
    m.fan(stone, rings[-1], (0.0, size * flat * 1.06, 0.0))
    return m


def campfire():
    rng = random.Random(5)
    m = Model()
    for i in range(11):
        a = math.tau * i / 11
        m.moved(rock(20 + i, rng.uniform(0.12, 0.17), flat=0.95), place(0.72 * math.cos(a), 0.0, 0.72 * math.sin(a), turn=rng.uniform(0, 6)))
    ash = m.material("Ash", (0.03, 0.028, 0.027))
    m.fan(ash, m.ring(0.66, 0.015, 14), (0, 0.05, 0))
    for i in range(5):
        a = math.tau * i / 5
        m.moved(log(0.85, 0.075, 30 + i), place(0.2 * math.cos(a), 0.24, 0.2 * math.sin(a), turn=-a, roll=-0.62))
    return m


def tent():
    m = Model()
    canvas = m.material("Canvas", (0.5, 0.33, 0.13), two_sided=True)
    inside = m.material("Canvas Shade", (0.2, 0.14, 0.07), two_sided=True)
    pole = m.material("Pole", CUT)
    w, h, d = 1.25, 1.65, 1.5
    m.add(canvas, (d, 0, w), (d, h, 0), (-d, h, 0), (-d, 0, w))
    m.add(canvas, (-d, 0, -w), (-d, h, 0), (d, h, 0), (d, 0, -w))
    m.add(inside, (-d, 0, w), (-d, h, 0), (-d, 0, -w))
    # The open side, with its two flaps.
    m.add(inside, (d, 0, w), (d + 0.35, 0, w * 0.75), (d, h, 0))
    m.add(inside, (d, 0, -w), (d, h, 0), (d + 0.35, 0, -w * 0.75))
    for x in (-d - 0.02, d + 0.02):
        m.moved(log(2.0, 0.03, 3), place(x, 0.95, 0, roll=math.pi / 2))
    return m


def torch():
    m = Model()
    m.moved(log(1.5, 0.035, 8), place(0, 0.75, 0, roll=math.pi / 2))
    cloth = m.material("Wrap", (0.06, 0.045, 0.035))
    low, mid, high = m.ring(0.05, 1.36, 8), m.ring(0.085, 1.48, 8), m.ring(0.06, 1.62, 8)
    m.skin(cloth, low, mid)
    m.skin(cloth, mid, high)
    m.fan(cloth, high, (0, 1.65, 0))
    m.fan(cloth, low, (0, 1.36, 0), up=False)
    return m


def shade():
    """A cloak with nobody in it; its front is +Z here, +X once imported."""
    rng = random.Random(9)
    m = Model()
    cloak = m.material("Cloak", (0.012, 0.011, 0.02), roughness=0.8)
    hollow = m.material("Hollow", (0.001, 0.001, 0.002), roughness=1.0)
    eyes = m.material("Eyes", (0.3, 0.02, 0.02), emissive=(5.0, 0.35, 0.08))
    rings = []
    for k, (r, y) in enumerate([(0.52, 0.12), (0.4, 0.55), (0.34, 1.0), (0.4, 1.32), (0.26, 1.5)]):
        # The hem is torn.
        rings.append([(x, h + (rng.uniform(-0.12, 0.12) if k == 0 else 0), z) for x, h, z in m.ring(r, y, 10, turn=0.15 * k)])
    for low, high in zip(rings, rings[1:]):
        m.skin(cloak, low, high)
    m.fan(hollow, rings[0], (0, 0.5, 0), up=False)
    # The hood, open in front.
    hood = [m.ring(0.2, 1.48, 10), m.ring(0.255, 1.66, 10), m.ring(0.21, 1.84, 10)]
    for low, high in zip(hood, hood[1:]):
        for i in range(10):
            j = (i + 1) % 10
            front = (low[i][2] + low[j][2]) / 2 > 0.17
            m.add(hollow if front else cloak, low[i], high[i], high[j], low[j])
    m.fan(cloak, hood[-1], (0, 1.98, -0.1))
    for side in (-1, 1):
        x, y, z, s = side * 0.075, 1.67, 0.262, 0.026
        m.add(eyes, (x - s, y, z), (x, y - s * 0.7, z), (x + s, y + side * s * 0.5, z), (x, y + s * 0.7, z))
    return m


def grass(seed):
    rng = random.Random(seed)
    m = Model()
    dark = m.material("Grass", (0.035, 0.085, 0.022), two_sided=True)
    light = m.material("Grass Tips", (0.075, 0.13, 0.03), two_sided=True)
    for _ in range(26):
        x, z = rng.gauss(0, 0.42), rng.gauss(0, 0.42)
        a, h, w = rng.uniform(0, math.tau), rng.uniform(0.14, 0.34), rng.uniform(0.012, 0.022)
        lean = (rng.uniform(-0.1, 0.1), rng.uniform(-0.1, 0.1))
        dx, dz = math.cos(a) * w, math.sin(a) * w
        middle = (x + lean[0] * 0.4, h * 0.6, z + lean[1] * 0.4)
        m.add(dark, (x - dx, 0, z - dz), (x + dx, 0, z + dz), (middle[0] + dx * 0.7, middle[1], middle[2] + dz * 0.7), (middle[0] - dx * 0.7, middle[1], middle[2] - dz * 0.7))
        m.add(light, (middle[0] - dx * 0.7, middle[1], middle[2] - dz * 0.7), (middle[0] + dx * 0.7, middle[1], middle[2] + dz * 0.7), (x + lean[0], h, z + lean[1]))
    return m


def main():
    out = Path(sys.argv[1]) / "Content/models"
    for name, model in {
        "pine_tall": pine(3, 10.5, 6), "pine": pine(11, 8.6, 5), "pine_young": pine(17, 6.6, 4),
        "log": log(), "bench": log(1.9, 0.21, 12), "rock": rock(2, 0.85), "boulder": rock(7, 1.7, flat=0.75),
        "campfire": campfire(), "tent": tent(), "torch": torch(), "shade": shade(), "grass": grass(4),
    }.items():
        model.write(out / f"{name}.glb")


main()
