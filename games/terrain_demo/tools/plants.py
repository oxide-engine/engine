"""Generates the demo plants (Content/foliage/*.glb). Standard library only."""
import json, math, random, struct
from pathlib import Path

OUT = Path(__file__).parent.parent / "Content" / "foliage"


def write(name, parts):
    """parts: (name, linear colour, double sided, positions, normals, indices[, vertex colours])."""
    blob, views, accessors, prims, materials = b"", [], [], [], []

    def push(data, fmt, count, kind, component, **extra):
        nonlocal blob
        raw = struct.pack(f"<{len(data)}{fmt}", *data)
        views.append({"buffer": 0, "byteOffset": len(blob), "byteLength": len(raw)})
        accessors.append({"bufferView": len(views) - 1, "componentType": component, "count": count, "type": kind, **extra})
        blob += raw + b"\0" * (-len(raw) % 4)
        return len(accessors) - 1

    for label, color, two_sided, pos, nor, idx, *rest in parts:
        flat = [c for p in pos for c in p]
        low = [min(p[i] for p in pos) for i in range(3)]
        high = [max(p[i] for p in pos) for i in range(3)]
        prims.append({
            "attributes": {
                "POSITION": push(flat, "f", len(pos), "VEC3", 5126, min=low, max=high),
                "NORMAL": push([c for n in nor for c in n], "f", len(nor), "VEC3", 5126),
                "TEXCOORD_0": push([0.0] * (2 * len(pos)), "f", len(pos), "VEC2", 5126),
            },
            "indices": push(idx, "I", len(idx), "SCALAR", 5125),
            "material": len(materials),
        })
        if rest:
            prims[-1]["attributes"]["COLOR_0"] = push([c for v in rest[0] for c in v], "f", len(pos), "VEC3", 5126)
        materials.append({"name": label, "doubleSided": two_sided, "pbrMetallicRoughness": {
            "baseColorFactor": [*color, 1], "metallicFactor": 0, "roughnessFactor": 0.9}})
    doc = {"asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": name}],
           "meshes": [{"name": name, "primitives": prims}], "materials": materials, "accessors": accessors,
           "bufferViews": views, "buffers": [{"byteLength": len(blob)}]}
    text = json.dumps(doc, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    total = 12 + 8 + len(text) + 8 + len(blob)
    (OUT / f"{name}.glb").write_bytes(
        struct.pack("<4sII", b"glTF", 2, total) + struct.pack("<I4s", len(text), b"JSON") + text
        + struct.pack("<I4s", len(blob), b"BIN\0") + blob)


def cone(y0, y1, r0, r1, sides, rnd=0.0):
    pos, nor, idx = [], [], []
    for s in range(sides):
        a, b = (2 * math.pi * k / sides for k in (s, s + 1))
        jitter = [1 + rnd * math.sin(7 * k) for k in (s, (s + 1) % sides)]
        mid, rise = (a + b) / 2, (r0 - r1) / (y1 - y0)
        n = (math.cos(mid), rise, math.sin(mid))
        size = math.sqrt(sum(c * c for c in n))
        base = len(pos)
        pos += [(math.cos(a) * r0 * jitter[0], y0, math.sin(a) * r0 * jitter[0]), (math.cos(b) * r0 * jitter[1], y0, math.sin(b) * r0 * jitter[1]),
                (math.cos(b) * r1, y1, math.sin(b) * r1), (math.cos(a) * r1, y1, math.sin(a) * r1)]
        nor += [tuple(c / size for c in n)] * 4
        idx += [base, base + 2, base + 1, base, base + 3, base + 2]
    return pos, nor, idx


def join(*meshes):
    pos, nor, idx = [], [], []
    for p, n, i in meshes:
        idx += [k + len(pos) for k in i]
        pos += p
        nor += n
    return pos, nor, idx


def grass():
    """Curved blades lit one by one: the normal follows each blade (with a little sky, so a
    meadow stays soft), the foot is dark as if the others shaded it, the tip is light."""
    rng, pos, nor, idx, col = random.Random(4), [], [], [], []
    # Height along the blade, how far it has leaned, half width, light that gets there.
    rings = [(0.0, 0.0, 1.0, 0.22), (0.38, 0.14, 0.92, 0.5), (0.72, 0.5, 0.65, 0.82), (1.0, 1.0, 0.0, 1.0)]
    for _ in range(26):
        x, z, a = rng.uniform(-0.28, 0.28), rng.uniform(-0.28, 0.28), rng.uniform(0, 2 * math.pi)
        h, w, lean = rng.uniform(0.25, 0.55), 0.018, rng.uniform(0.08, 0.26)
        dx, dz = math.cos(a), math.sin(a)
        shade = rng.uniform(0.7, 1.0)
        # One blade in five is dry.
        tint = (1.0, 0.82, 0.75) if rng.random() < 0.2 else (rng.uniform(0.5, 0.68), 1.0, rng.uniform(0.6, 1.0))
        base = len(pos)
        for k, (up, out, width, light) in enumerate(rings):
            before, after = rings[max(k - 1, 0)], rings[min(k + 1, len(rings) - 1)]
            rise, run = (after[0] - before[0]) * h, (after[1] - before[1]) * lean
            for side in ((-1, 1) if width > 0 else (0,)):
                pos.append((x + dx * lean * out + side * dz * w * width, up * h, z + dz * lean * out - side * dx * w * width))
                # Across the blade the normal opens a little, as if it were folded.
                n = (-dx * rise + side * dz * 0.3 * h, run + 0.55 * h, -dz * rise - side * dx * 0.3 * h)
                size = math.sqrt(sum(c * c for c in n))
                nor.append(tuple(c / size for c in n))
                col.append(tuple(c * light * shade for c in tint))
        idx += [base + k for k in (0, 1, 2, 2, 1, 3, 2, 3, 4, 4, 3, 5, 4, 5, 6)]
    return pos, nor, idx, col


OUT.mkdir(parents=True, exist_ok=True)
write("grass", [("Grass", (0.2, 0.3, 0.07), True, *grass())])
write("pine", [
    ("Bark", (0.09, 0.05, 0.03), False, *cone(-0.4, 2.2, 0.22, 0.14, 8)),
    ("Needles", (0.02, 0.09, 0.03), True, *join(*(cone(1.2 + k * 1.15, 3.4 + k * 1.15, 1.7 - k * 0.38, 0.0, 14, 0.12) for k in range(4)))),
])
