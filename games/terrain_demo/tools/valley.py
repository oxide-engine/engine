"""Creates the demo valley: heightmap, terrain textures, then the real terrain
through the editor open on the demo (control API), as a user would do it.

    oxide editor launch --project games/terrain_demo --game target/debug/terrain_demo.exe
    python games/terrain_demo/tools/valley.py [port]

Everything is generated from scratch: CC0.
"""
import json
import pathlib
import subprocess
import sys
import tempfile

import numpy as np
from PIL import Image

HERE = pathlib.Path(__file__).resolve().parent.parent
ROOT = HERE.parent.parent
PORT = sys.argv[1] if len(sys.argv) > 1 else "17777"
SIDE = 513
# Heights of the terrain created by the editor: 0 = LOW, 65535 = HIGH.
LOW, HIGH = -256.0, 256.0
ASSET = "terrains/valley.oxterrain"


def noise(size, cells, seed, octaves=5, gain=0.5):
    """Value noise that repeats at the edges, between -1 and 1."""
    rng = np.random.default_rng(seed)
    total, weight, out = 0.0, 1.0, np.zeros((size, size))
    for octave in range(octaves):
        n = cells << octave
        if n > size:
            break
        grid = rng.uniform(-1, 1, (n, n))
        at = np.arange(size) * n / size
        i = at.astype(int)
        t = at - i
        t = t * t * t * (t * (t * 6 - 15) + 10)
        a, b = i % n, (i + 1) % n
        ty, tx = t[:, None], t[None, :]
        top = grid[np.ix_(a, a)] * (1 - tx) + grid[np.ix_(a, b)] * tx
        low = grid[np.ix_(b, a)] * (1 - tx) + grid[np.ix_(b, b)] * tx
        out += (top * (1 - ty) + low * ty) * weight
        total += weight
        weight *= gain
    return out / total


def turned(values):
    """The valley was born with its length along the rows: this lays it along X."""
    return np.rot90(values, -1)


def heights():
    """The bottom of a valley that winds along X between two ranges, with a meadow
    in the middle. Columns go along X (forward), rows along Y (right)."""
    axis = np.linspace(-1, 1, SIDE)
    x, y = np.meshgrid(axis, axis)
    middle = -0.22 * np.sin(x * 3.0) - 0.06 * np.sin(x * 8.0 - 1.0)
    away = np.abs(y - middle)
    rise = np.clip((away - 0.18) / 0.75, 0, 1)
    rise = rise * rise * (3 - 2 * rise)
    ridges = 1 - np.abs(turned(noise(SIDE, 4, 7, 6)))
    hills = turned(noise(SIDE, 3, 11, 5))
    height = rise * (45 + 70 * ridges**3) + hills * (2.5 + 14 * rise)
    # The stream bed.
    height -= 2.5 * np.exp(-((away / 0.018) ** 2))
    return height


def ground(name, dark, light, cells, seed, bump):
    """Colour and normal that repeat, from a noise."""
    size = 512
    h = noise(size, cells, seed, 6, 0.65)
    h = (h - h.min()) / (h.max() - h.min())
    color = np.array(dark) + (np.array(light) - np.array(dark)) * h[..., None]
    folder = HERE / "Content/ground"
    folder.mkdir(parents=True, exist_ok=True)
    Image.fromarray((color * 255).astype(np.uint8)).save(folder / f"{name}.png", optimize=True)
    dx = (np.roll(h, -1, 1) - np.roll(h, 1, 1)) * bump
    dy = (np.roll(h, -1, 0) - np.roll(h, 1, 0)) * bump
    n = np.stack([-dx, dy, np.ones_like(h)], -1)
    n /= np.linalg.norm(n, axis=-1, keepdims=True)
    Image.fromarray(((n * 0.5 + 0.5) * 255).astype(np.uint8)).save(folder / f"{name}_normal.png", optimize=True)


def editor(method, **params):
    cli = ROOT / "target/debug/oxide.exe"
    done = subprocess.run([str(cli), "editor", method, json.dumps(params), "--port", PORT], capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit(f"{method}: {done.stdout}{done.stderr}")
    return json.loads(done.stdout or "null")


def paint(layer, radius, spacing, strength=0.6, **where):
    """Paints a layer at the points that meet the conditions."""
    points = editor("terrain.scatter", center=[0, 0], radius=370, spacing=spacing, seed=3, **where)
    spots = [[p["position"][0], p["position"][1]] for p in points]
    print(f"{layer}: {len(spots)} brush strokes")
    for i in range(0, len(spots), 200):
        editor("terrain.stroke", terrain=ASSET, tool="paint", layer=layer, radius=radius, strength=strength, falloff=0.7,
               points=spots[i : i + 200], seconds=0.15)


def main():
    ground("grass", (0.16, 0.22, 0.07), (0.34, 0.42, 0.16), 24, 1, 5)
    ground("dirt", (0.24, 0.17, 0.11), (0.45, 0.35, 0.25), 12, 2, 6)
    ground("rock", (0.26, 0.25, 0.24), (0.55, 0.53, 0.50), 6, 3, 14)

    samples = np.clip((heights() - LOW) / (HIGH - LOW) * 65535, 0, 65535).round().astype("<u2")
    heightmap = pathlib.Path(tempfile.gettempdir()) / "valley.r16"
    heightmap.write_bytes(samples.tobytes())
    editor("terrain.create", heightmap=str(heightmap), asset=ASSET)
    # The game already shows the terrain with the "Valley" entity: the new one is not needed.
    extra = [e["id"] for e in editor("entity.list") if e["name"] == "Terrain"]
    if extra:
        editor("entity.delete", entities=extra)

    for name, tiling, triplanar in [("Grass", 3.0, False), ("Dirt", 3.0, False), ("Rock", 8.0, True)]:
        path = f"ground/{name.lower()}"
        editor("terrain.layer", terrain=ASSET, layer=name, albedo=f"{path}.png", normal=f"{path}_normal.png",
               color=[1, 1, 1], tiling=tiling, triplanar=triplanar)
    paint("Dirt", 7, 5, 0.5, slope=[24, 36])
    paint("Rock", 7, 4, 0.9, slope=[34, 90])
    paint("Dirt", 4, 2.5, 0.8, altitude=[-100, -1.6], slope=[0, 24])

    editor("foliage.set", terrain=ASSET, name="Grass", mesh="foliage/grass.glb", density=260, scale=[0.7, 1.3], slope=[0, 30],
           layer="Grass", layer_threshold=0.6, draw_distance=90, cast_shadows=False, wind=0.5)
    editor("foliage.set", terrain=ASSET, name="Pine", mesh="foliage/pine.glb", density=1.4, scale=[0.7, 1.6], align=0.0,
           slope=[6, 32], altitude=[2, 70], layer="Grass", layer_threshold=0.5, draw_distance=0, wind=0.15)

    # Saving the level writes the terrain files; the level itself is not needed
    # (the game creates the entities), so it goes in a temporary folder.
    editor("scene.save", path=str(pathlib.Path(tempfile.gettempdir()) / "valley.scn.ron"))
    # The layer textures are compressed when the import sees the terrain.
    editor("content.import")


if __name__ == "__main__":
    main()
