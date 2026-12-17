"""Writes a dense procedural rock as a GLB (glTF axes: +Y up), for the Facet level.

usage: python make_rock.py <out.glb> [subdivisions]
"""
import json
import struct
import sys

import numpy as np


def icosphere(levels):
    t = (1.0 + 5 ** 0.5) / 2.0
    v = [(-1, t, 0), (1, t, 0), (-1, -t, 0), (1, -t, 0), (0, -1, t), (0, 1, t), (0, -1, -t), (0, 1, -t),
         (t, 0, -1), (t, 0, 1), (-t, 0, -1), (-t, 0, 1)]
    f = [(0, 11, 5), (0, 5, 1), (0, 1, 7), (0, 7, 10), (0, 10, 11), (1, 5, 9), (5, 11, 4), (11, 10, 2), (10, 7, 6),
         (7, 1, 8), (3, 9, 4), (3, 4, 2), (3, 2, 6), (3, 6, 8), (3, 8, 9), (4, 9, 5), (2, 4, 11), (6, 2, 10),
         (8, 6, 7), (9, 8, 1)]
    verts = [np.array(p, dtype=np.float64) / np.linalg.norm(p) for p in v]
    faces = f
    for _ in range(levels):
        cache = {}

        def mid(a, b):
            key = (a, b) if a < b else (b, a)
            if key not in cache:
                m = verts[a] + verts[b]
                verts.append(m / np.linalg.norm(m))
                cache[key] = len(verts) - 1
            return cache[key]

        new = []
        for a, b, c in faces:
            ab, bc, ca = mid(a, b), mid(b, c), mid(c, a)
            new += [(a, ab, ca), (b, bc, ab), (c, ca, bc), (ab, bc, ca)]
        faces = new
    return np.array(verts), np.array(faces, dtype=np.uint32)


def displacement(n, rng):
    """Rocky fBm made of random ridged waves over the unit sphere."""
    d = np.zeros(len(n))
    amplitude, frequency = 0.22, 1.6
    for octave in range(7):
        waves = 10
        dirs = rng.normal(size=(waves, 3))
        dirs /= np.linalg.norm(dirs, axis=1, keepdims=True)
        phase = rng.uniform(0, 2 * np.pi, waves)
        layer = np.zeros(len(n))
        for k in range(waves):
            s = np.sin(n @ dirs[k] * frequency + phase[k])
            layer += (1.0 - np.abs(s)) if octave >= 2 else s  # ridges for the small details
        d += amplitude * layer / waves
        amplitude *= 0.5
        frequency *= 2.1
    return d


def main():
    out = sys.argv[1]
    levels = int(sys.argv[2]) if len(sys.argv) > 2 else 7
    rng = np.random.default_rng(7)
    n, faces = icosphere(levels)
    # Squashed and stretched so it reads as a boulder, not a ball.
    shape = np.array([1.35, 0.8, 1.0])  # glTF: x, y (up), z
    # Planar cuts: flat faces and edges make it read as broken stone.
    base = np.ones(len(n))
    for _ in range(9):
        d = rng.normal(size=3)
        d /= np.linalg.norm(d)
        offset = rng.uniform(0.62, 0.86)
        facing = n @ d
        cut = np.where(facing > 1e-3, offset / np.maximum(facing, 1e-3), np.inf)
        base = np.minimum(base, cut)
    r = base + displacement(n, rng) * 0.8
    p = n * r[:, None] * shape
    # A flat-ish bottom so it sits on the ground.
    floor = -0.45
    below = p[:, 1] < floor
    p[below, 1] = floor + (p[below, 1] - floor) * 0.15
    p -= np.array([0.0, p[:, 1].min(), 0.0])  # base at y = 0

    # Smooth normals.
    normals = np.zeros_like(p)
    tri = p[faces]
    fn = np.cross(tri[:, 1] - tri[:, 0], tri[:, 2] - tri[:, 0])
    for i in range(3):
        np.add.at(normals, faces[:, i], fn)
    normals /= np.linalg.norm(normals, axis=1, keepdims=True)

    positions = p.astype(np.float32)
    normals = normals.astype(np.float32)
    indices = faces.astype(np.uint32).reshape(-1)
    blobs = [positions.tobytes(), normals.tobytes(), indices.tobytes()]
    offsets, binary = [], b""
    for b in blobs:
        offsets.append(len(binary))
        binary += b
        binary += b"\0" * ((4 - len(binary) % 4) % 4)

    gltf = {
        "asset": {"version": "2.0", "generator": "OxideEngine showcase rock"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"name": "Rock", "mesh": 0}],
        "meshes": [{"name": "Rock", "primitives": [{
            "attributes": {"POSITION": 0, "NORMAL": 1}, "indices": 2, "material": 0}]}],
        "materials": [{"name": "Rock", "pbrMetallicRoughness": {
            "baseColorFactor": [0.42, 0.38, 0.33, 1.0], "metallicFactor": 0.0, "roughnessFactor": 0.85}}],
        "buffers": [{"byteLength": len(binary)}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": offsets[0], "byteLength": len(blobs[0]), "target": 34962},
            {"buffer": 0, "byteOffset": offsets[1], "byteLength": len(blobs[1]), "target": 34962},
            {"buffer": 0, "byteOffset": offsets[2], "byteLength": len(blobs[2]), "target": 34963},
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": len(positions), "type": "VEC3",
             "min": positions.min(axis=0).tolist(), "max": positions.max(axis=0).tolist()},
            {"bufferView": 1, "componentType": 5126, "count": len(normals), "type": "VEC3"},
            {"bufferView": 2, "componentType": 5125, "count": len(indices), "type": "SCALAR"},
        ],
    }
    js = json.dumps(gltf, separators=(",", ":")).encode()
    js += b" " * ((4 - len(js) % 4) % 4)
    total = 12 + 8 + len(js) + 8 + len(binary)
    with open(out, "wb") as f:
        f.write(struct.pack("<III", 0x46546C67, 2, total))
        f.write(struct.pack("<II", len(js), 0x4E4F534A) + js)
        f.write(struct.pack("<II", len(binary), 0x004E4942) + binary)
    print(f"{out}: {len(positions)} vertices, {len(indices) // 3} triangles, {total / 1e6:.1f} MB")


if __name__ == "__main__":
    main()
