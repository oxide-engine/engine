"""Generates the example textures of the graph materials (rock: albedo and normal map).

Usage: python docs/material-graph/gen_textures.py
Writes to templates/third_person/Content/materials/textures/. The images tile
without seams (periodic noise) and are deterministic (fixed seed).
"""
import os
import numpy as np
from PIL import Image

SIZE = 512
OUT = os.path.join(os.path.dirname(__file__), "..", "..", "templates", "third_person", "Content", "materials", "textures")


def value_noise(rng, cells):
    """Periodic value noise: `cells` cells per side, smoothstep interpolation."""
    lattice = rng.random((cells, cells))
    coords = np.arange(SIZE) * cells / SIZE
    i0 = np.floor(coords).astype(int) % cells
    i1 = (i0 + 1) % cells
    f = coords - np.floor(coords)
    u = f * f * (3 - 2 * f)
    a = lattice[np.ix_(i0, i0)]
    b = lattice[np.ix_(i0, i1)]
    c = lattice[np.ix_(i1, i0)]
    d = lattice[np.ix_(i1, i1)]
    ux = u[np.newaxis, :]
    uy = u[:, np.newaxis]
    return (a * (1 - ux) + b * ux) * (1 - uy) + (c * (1 - ux) + d * ux) * uy


def fbm(rng, base, octaves):
    total = np.zeros((SIZE, SIZE))
    amplitude, norm = 1.0, 0.0
    for octave in range(octaves):
        total += amplitude * value_noise(rng, base * 2**octave)
        norm += amplitude
        amplitude *= 0.5
    return total / norm


def main():
    rng = np.random.default_rng(7)
    os.makedirs(OUT, exist_ok=True)
    height = fbm(rng, 4, 7)
    # Cracks: ridges of a second noise, carved into the height.
    ridges = 1.0 - np.abs(fbm(rng, 6, 5) * 2.0 - 1.0)
    cracks = np.clip((ridges - 0.86) / 0.14, 0, 1)
    height = np.clip(height - cracks * 0.35, 0, 1)
    height = (height - height.min()) / (height.max() - height.min())

    tone = fbm(rng, 3, 5)
    grain = fbm(rng, 64, 2)
    base = np.stack([0.42 + 0.20 * tone, 0.40 + 0.19 * tone, 0.37 + 0.18 * tone], axis=-1)
    albedo = base * (0.55 + 0.6 * height[..., np.newaxis]) * (0.9 + 0.2 * grain[..., np.newaxis])
    albedo *= 1.0 - 0.55 * cracks[..., np.newaxis]
    Image.fromarray((np.clip(albedo, 0, 1) * 255).astype(np.uint8), "RGB").save(os.path.join(OUT, "rock_albedo.png"), optimize=True)

    # Normal from the (periodic) height differences, Y towards the top of the image (OpenGL).
    strength = 6.0
    dx = (np.roll(height, -1, axis=1) - np.roll(height, 1, axis=1)) * strength
    dy = (np.roll(height, -1, axis=0) - np.roll(height, 1, axis=0)) * strength
    normal = np.stack([-dx, dy, np.ones_like(height)], axis=-1)
    normal /= np.linalg.norm(normal, axis=-1, keepdims=True)
    Image.fromarray(((normal * 0.5 + 0.5) * 255).astype(np.uint8), "RGB").save(os.path.join(OUT, "rock_normal.png"), optimize=True)
    print("written rock_albedo.png and rock_normal.png in", os.path.abspath(OUT))


if __name__ == "__main__":
    main()
