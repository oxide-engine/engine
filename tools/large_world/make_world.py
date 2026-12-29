"""Makes a project with a world of 8 x 8 km and as many placed objects as asked: a city in
the middle, houses around it, then woods and rocks to the border, on a terrain.

    python tools/large_world/make_world.py <project folder> [--objects 100000] [--size 8192]
           [--seed 1] [--level main] [--one-file] [--only-level] [--no-terrain] [--shift 0]

It is what docs/large-worlds.md measures with. The game is `games/large_world`. Everything is
made here (CC0). The level is a large world, in tiles; `--one-file` makes one like the others,
with everything always loaded. `--shift` puts the whole world that many metres away from the
origin. `--only-level` leaves the models and the heights of the terrain that are there already.
Axes: X forward, Y right, Z up (docs/axes.md).
"""
import argparse
import json
import math
import random
import re
import struct
import sys
import uuid
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import models as world_models

ROOT = Path(__file__).resolve().parents[2]
BLOCK, STREET = 80.0, 16.0
PITCH = BLOCK + STREET
CITY_HEIGHT = 12.0
TILE = 256


def n(x):
    x = round(float(x), 4)
    return f"{x:.1f}" if x == int(x) else repr(x)


class Level:
    """The objects of a level, each a block of text under its number."""

    def __init__(self, seed):
        self.numbers = random.Random(seed ^ 0x5EED)
        self.objects = {}
        # What belongs to the whole level, and stays in its file.
        self.whole = set()

    def number(self):
        while True:
            # The low half of an entity cannot be zero.
            number = self.numbers.getrandbits(53)
            if number & 0xFFFFFFFF and number not in self.objects:
                return number

    def add(self, name, at, turn=0.0, scale=1.0, folder=None, parent=None, **components):
        number = self.number()
        half = turn / 2
        rows = {
            "bevy_camera::visibility::Visibility": "Inherited",
            "bevy_ecs::name::Name": json.dumps(name),
            "bevy_transform::components::transform::Transform":
                f"(translation: ({n(at[0])}, {n(at[1])}, {n(at[2])}), rotation: (0.0, 0.0, {n(math.sin(half))}, {n(math.cos(half))}), scale: ({n(scale)}, {n(scale)}, {n(scale)}))",
        }
        if folder:
            rows["oxide_runtime::folders::EditorFolder"] = f'(path: "{folder}")'
        if parent is not None:
            rows["bevy_ecs::hierarchy::ChildOf"] = f"({parent})"
        rows.update({key.replace("__", "::"): value for key, value in components.items()})
        self.objects[number] = rows
        return number

    def model(self, name, path, at, turn=0.0, scale=1.0, folder=None, **components):
        return self.add(name, at, turn, scale, folder, oxide_runtime__instances__AssetInstance=f'(path: "{path}.gltf")', **components)

    def write(self, path, tiles):
        folder = path.with_name(path.name.removesuffix(".scn.ron") + ".tiles")
        for old in folder.glob("*.oxtile"):
            old.unlink()
        if not tiles:
            return self.write_file(path, self.objects)
        files = {path: list(self.whole)}
        folder.mkdir(exist_ok=True)
        for number in self.objects.keys() - self.whole:
            top = number
            while parent := self.objects[top].get("bevy_ecs::hierarchy::ChildOf"):
                top = int(parent.strip("()"))
            x, y = re.search(r"translation: \(([^,]+), ([^,]+), ", self.objects[top]["bevy_transform::components::transform::Transform"]).groups()
            corner = [math.floor(float(v) / TILE) * TILE for v in (x, y)]
            files.setdefault(folder / f"x{corner[0]}_y{corner[1]}.oxtile", []).append(number)
        for file, numbers in files.items():
            self.write_file(file, numbers)

    def write_file(self, path, numbers):
        with open(path, "w", encoding="utf-8", newline="\n") as file:
            file.write("(\n  resources: {},\n  entities: {\n")
            for number in sorted(numbers):
                file.write(f"    {number}: (\n      components: {{\n")
                for key, value in sorted(self.objects[number].items()):
                    file.write(f'        "{key}": {value},\n')
                file.write("      },\n    ),\n")
            file.write("  },\n)\n")


def noise(size, cells, seed, octaves, gain=0.5):
    """Value noise between -1 and 1."""
    rng = np.random.default_rng(seed)
    total, weight, out = 0.0, 1.0, np.zeros((size, size), np.float32)
    for octave in range(octaves):
        count = cells << octave
        if count > size:
            break
        grid = rng.uniform(-1, 1, (count + 1, count + 1)).astype(np.float32)
        at = np.arange(size, dtype=np.float32) * count / size
        i = at.astype(int)
        t = at - i
        t = t * t * (3 - 2 * t)
        ty, tx = t[:, None], t[None, :]
        top = grid[np.ix_(i, i)] * (1 - tx) + grid[np.ix_(i, i + 1)] * tx
        low = grid[np.ix_(i + 1, i)] * (1 - tx) + grid[np.ix_(i + 1, i + 1)] * tx
        out += (top * (1 - ty) + low * ty) * weight
        total += weight
        weight *= gain
    return out / total


class Ground:
    """The heights of the terrain: flat under the city, hills towards the border."""

    def __init__(self, size, flat, seed):
        self.size = size
        self.chunks = max(1, min(64, round(size / 128)))
        self.spacing = size / (self.chunks * 64)
        side = self.chunks * 64 + 1
        axis = np.linspace(-size / 2, size / 2, side, dtype=np.float32)
        x, y = np.meshgrid(axis, axis)
        away = np.maximum(np.abs(x), np.abs(y))
        rise = np.clip((away - flat) / max(size / 2 - flat, 1), 0, 1)
        rise = rise * rise * (3 - 2 * rise)
        hills, ridges = noise(side, 9, seed, 8), 1 - np.abs(noise(side, 6, seed + 1, 8))
        self.heights = CITY_HEIGHT - 0.3 + np.minimum(rise * 6, 1) * hills * 14 + rise * (ridges**2 * 190 + hills * 50)
        self.steep = np.hypot(*np.gradient(self.heights, self.spacing))

    def at(self, x, y):
        side = self.heights.shape[0] - 1
        gx = min(max((x + self.size / 2) / self.spacing, 0), side - 1e-3)
        gy = min(max((y + self.size / 2) / self.spacing, 0), side - 1e-3)
        i, j = int(gx), int(gy)
        fx, fy = gx - i, gy - j
        h = self.heights
        return float((h[j, i] * (1 - fx) + h[j, i + 1] * fx) * (1 - fy) + (h[j + 1, i] * (1 - fx) + h[j + 1, i + 1] * fx) * fy)

    def write(self, folder):
        import zstandard

        low, high = -256.0, 512.0
        side = self.heights.shape[0]
        values = np.clip((self.heights - low) / (high - low) * 65535, 0, 65535).round().astype(np.int32)
        delta = np.diff(values, axis=1, prepend=0).astype(np.int16).astype(np.int32)
        zigzag = ((delta << 1) ^ (delta >> 15)).astype(np.uint16)
        rock = np.clip((self.steep - 0.45) * 4, 0, 1)
        dirt = np.clip(noise(side, 40, 5, 4) * 2.5 - 0.6, 0, 1) * (1 - rock)
        weights = np.zeros((8, side, side), np.uint8)
        weights[1], weights[2] = (dirt * 255).astype(np.uint8), (rock * 255).astype(np.uint8)
        weights[0] = 255 - weights[1] - weights[2]
        raw = (zigzag & 255).astype(np.uint8).tobytes() + (zigzag >> 8).astype(np.uint8).tobytes() + weights.tobytes() + struct.pack("<I", 0)
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "world.oxterraindata").write_bytes(b"OXTR" + struct.pack("<IIIQ", 1, side, side, len(raw)) + zstandard.compress(raw, 3))
        (folder / "world.oxterrain").write_text(
            f"(\n    chunks: ({self.chunks}, {self.chunks}),\n    spacing: {n(self.spacing)},\n    min_height: {n(low)},\n    max_height: {n(high)},\n)\n")


def city(level, ground, blocks, keep, rng, sizes):
    """Blocks with buildings on their border, and what stands in the streets."""
    half = (blocks - 1) / 2
    sides = [(0, -1), (1, 0), (0, 1), (-1, 0)]
    for by in range(blocks):
        for bx in range(blocks):
            x, y = (bx - half) * PITCH, (by - half) * PITCH
            z = CITY_HEIGHT
            place = f"City/Block {bx:02}-{by:02}"
            level.model(f"Sidewalk_{bx:02}_{by:02}", "props/sidewalk", (x, y, z), folder=place)
            # The model is long along Y once it is imported.
            level.model(f"Road_X_{bx:02}_{by:02}", "props/road", (x, y + PITCH / 2, z), math.pi / 2, folder=place)
            level.model(f"Road_Y_{bx:02}_{by:02}", "props/road", (x + PITCH / 2, y, z + 0.004), folder=place)
            z += 0.15
            count = 0
            for side, (dx, dy) in enumerate(sides):
                # The front of a model looks along +X: out of the block.
                turn, along = math.atan2(dy, dx), 0.0
                while True:
                    kind = rng.randrange(len(sizes))
                    width, depth, _ = sizes[kind]
                    if along + width > BLOCK - 16:
                        break
                    # The width of a building runs along Y once it is imported.
                    s = along + width / 2 - (BLOCK - 16) / 2 + 2
                    out = BLOCK / 2 - depth / 2 - 3.5
                    px, py = x + dx * out - dy * s, y + dy * out + dx * s
                    count += 1
                    level.model(f"Building_{bx:02}_{by:02}_{count}", f"buildings/building_{kind:02}", (px, py, z), turn + math.pi / 2, folder=place)
                    along += width + rng.uniform(0.0, 2.5)
                edge = BLOCK / 2 - 1.2

                def street(what, model, s, out=edge, turned=0.0, chance=1.0, **more):
                    if rng.random() < chance * keep:
                        px, py = x + dx * out - dy * s, y + dy * out + dx * s
                        level.model(f"{what}_{bx:02}_{by:02}_{side}{int(s * 10):+}", model, (px, py, z + more.pop("up", 0.0)), turn + turned, folder=place, **more)

                for i in range(5):
                    street("Lamp", "props/street_lamp", -32 + i * 16)
                for i in range(6):
                    street("Tree", f"nature/tree_{rng.choice([1, 3, 5])}", -36 + i * 13 + rng.uniform(-1, 1), chance=0.6)
                for what, model, amount in (
                    ("Bench", "props/bench", 3), ("Bin", "props/bin", 4), ("Hydrant", "props/hydrant", 1), ("Planter", "props/planter", 3), ("Sign", f"props/sign_{rng.randrange(3)}", 3),
                    ("Kiosk", "props/kiosk", 0.25), ("Bus_Stop", "props/bus_stop", 0.25),
                ):
                    for _ in range(int(amount) + (rng.random() < amount % 1)):
                        street(what, model, rng.uniform(-37, 37), edge - rng.uniform(0.3, 1.4), math.pi)
                for i in range(7):
                    street("Car", f"props/car_{rng.randrange(5)}", -33 + i * 11 + rng.uniform(-1.5, 1.5), BLOCK / 2 + 1.6, math.pi / 2, 0.55, up=-0.13)
            # The yard inside the block.
            for _ in range(26):
                if rng.random() < keep:
                    what = rng.choice(["crate", "crate", "crate", "barrel_0", "barrel_1", "barrel_2", "dumpster", "barrier", "container_0", "planter"])
                    # Some of them can be pushed around.
                    moves = {"oxide_physics__components__RigidBody": "Dynamic"} if what.startswith(("crate", "barrel")) and rng.random() < 0.06 else {}
                    level.model(f"{what.split('_')[0].title()}_{bx:02}_{by:02}_{rng.randrange(10**6)}", f"props/{what}", (x + rng.uniform(-14, 14), y + rng.uniform(-14, 14), z), rng.uniform(0, math.tau), folder=place, **moves)
            if rng.random() < 0.5:
                level.add(f"Door_{bx:02}_{by:02}", (x + BLOCK / 2 - 2.0, y + 1.0, z), folder=place, oxide_runtime__actors__Actor='(actor: "Door", changes: [])')


def suburbs(level, ground, inner, outer, keep, rng):
    step = 30.0
    count = int(outer // step)
    for j in range(-count, count + 1):
        for i in range(-count, count + 1):
            x, y = i * step, j * step
            if max(abs(x), abs(y)) < inner + 30 or max(abs(x), abs(y)) > outer or rng.random() > 0.14 * keep:
                continue
            turn = rng.randrange(4) * math.pi / 2
            place = f"Suburbs/{int((x + outer) // 512):02}-{int((y + outer) // 512):02}"

            def put(name, model, dx, dy, turned=0.0):
                px, py = x + dx * math.cos(turn) - dy * math.sin(turn), y + dx * math.sin(turn) + dy * math.cos(turn)
                level.model(f"{name}_{i:+03}_{j:+03}_{int(dx * 10)}_{int(dy * 10)}", model, (px, py, ground.at(px, py) - 0.05), turn + turned, folder=place)

            put("House", f"houses/house_{rng.randrange(6):02}", 0, 0)
            for k in range(-3, 4):
                put("Fence", "props/fence", 12, k * 3.0, math.pi / 2)
            put("Car", f"props/car_{rng.randrange(5)}", 9, -7)
            for _ in range(rng.randrange(1, 4)):
                put("Tree", f"nature/tree_{rng.randrange(6)}", rng.uniform(-13, -8), rng.uniform(-12, 12), rng.uniform(0, 6))
            put("Bush", f"nature/bush_{rng.randrange(2)}", rng.uniform(8, 11), rng.uniform(2, 10))
            put("Bin", "props/bin", 11, 5)


def wild(level, ground, inner, size, count, rng):
    models = ["nature/tree_0", "nature/tree_2", "nature/tree_4", "nature/tree_1", "nature/rock_0", "nature/rock_1", "nature/rock_2", "nature/rock_3", "nature/bush_0", "nature/bush_1", "nature/log"]
    weights = [22, 22, 22, 8, 8, 6, 3, 1, 6, 6, 3]
    edge = size / 2 - 20
    while count > 0:
        x, y = rng.uniform(-edge, edge), rng.uniform(-edge, edge)
        # Things in a wood stand together.
        for _ in range(min(count, rng.randrange(4, 28))):
            px, py = x + rng.gauss(0, 22), y + rng.gauss(0, 22)
            if max(abs(px), abs(py)) > edge or max(abs(px), abs(py)) < inner + 40:
                continue
            model = rng.choices(models, weights)[0]
            kind = model.split("/")[1].split("_")[0].title()
            place = f"Wild/{int((px + size / 2) // 1024)}-{int((py + size / 2) // 1024)}"
            level.model(f"{kind}_{int(px * 10)}_{int(py * 10)}", model, (px, py, ground.at(px, py) - 0.1), rng.uniform(0, math.tau), rng.uniform(0.8, 1.35), folder=place)
            count -= 1


def settings(level, shift, ground):
    """The sky, the sun and the look of the picture, from the Landscape template."""
    before = set(level.objects)
    text = (ROOT / "templates/landscape/Content/levels/main.scn.ron").read_text(encoding="utf-8")
    for block in re.findall(r"^    \d+: \(\n      components: \{\n(.*?)^      \},\n    \),\n", text, re.S | re.M):
        name = re.search(r'"bevy_ecs::name::Name": "([^"]+)"', block).group(1)
        if name not in ("Camera", "Sky", "Sun", "Render Settings"):
            continue
        rows = dict(re.findall(r'^        "([^"]+)": (.*?),\n(?=        "|\Z)', block, re.S | re.M))
        if name == "Sky":
            rows["oxide_render::sky::Sky"] = re.sub(r'weather: "[^"]*"', 'weather: ""', rows["oxide_render::sky::Sky"])
        if name == "Camera":
            rows.pop("oxide_gameplay::character::FirstPersonCamera", None)
            rows["bevy_transform::components::transform::Transform"] = f"(translation: ({n(shift - 200)}, {n(shift)}, {n(CITY_HEIGHT + 60)}), rotation: (0.430459, -0.430459, -0.560986, 0.560986), scale: (1.0, 1.0, 1.0))"
        level.objects[level.number()] = rows
    if ground:
        level.add("Terrain", (shift, shift, 0.0), oxide_terrain__Terrain='(asset: "terrains/world.oxterrain", collision: true, cast_shadows: true, lod_error: 1.0)')
    # In front of the city hall there is somebody to walk with.
    level.add("Player", (shift + PITCH / 2, shift + PITCH / 2, CITY_HEIGHT + 1.2), oxide_runtime__actors__Actor='(actor: "First Person Player", changes: [])')
    level.whole = level.objects.keys() - before


def registry(content):
    """Every model with virtual geometry and automatic collision, as they would be in a project."""
    lines = []
    for path in sorted(p for p in content.rglob("*") if p.is_file() and p.name != ".oxassets"):
        name = path.relative_to(content).as_posix()
        entry = dict(path=name, guid=str(uuid.uuid5(uuid.NAMESPACE_URL, f"oxide-large-world/{name}")))
        if name.endswith(".gltf"):
            entry["gltf"] = dict(virtual_geometry=True, collision=dict(mode="auto"))
        lines.append(json.dumps(entry, separators=(",", ":")))
    (content / ".oxassets").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("project", type=Path)
    parser.add_argument("--objects", type=int, default=100_000)
    parser.add_argument("--size", type=float, default=8192.0)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--level", default="main")
    parser.add_argument("--shift", type=float, default=0.0)
    parser.add_argument("--one-file", action="store_true")
    parser.add_argument("--only-level", action="store_true")
    parser.add_argument("--no-terrain", action="store_true")
    options = parser.parse_args()

    content = options.project / "Content"
    (content / "levels").mkdir(parents=True, exist_ok=True)
    name = options.project.name
    project = options.project / f"{name}.oxideprj"
    if not project.exists():
        game = (ROOT / "games/large_world").as_posix()
        project.write_text(f'[project]\nname = "{name}"\nformat = 1\n\n[content]\ndir = "Content"\n\n[game]\ndir = "{game}"\nstart_level = "levels/{options.level}.scn.ron"\n')
    if not options.only_level:
        world_models.write_all(content)

    share = min(1.0, options.objects / 100_000)
    # A smaller world has a smaller city, not a thinner one: what is around the player weighs the same.
    blocks = max(3, round(21 * math.sqrt(share)))
    rng = random.Random(options.seed)
    inner = blocks * PITCH / 2
    outer = min(options.size / 2 - 50, inner + 900 * math.sqrt(share))
    ground = Ground(options.size, inner + 30, options.seed)
    if not options.only_level and not options.no_terrain:
        ground.write(content / "terrains")
    level = Level(options.seed)
    sizes = [(14, 12, 4), (18, 14, 5), (22, 16, 7), (16, 16, 9), (24, 14, 6), (12, 12, 3), (20, 18, 11), (28, 16, 8), (15, 13, 6), (18, 18, 14), (26, 20, 5), (13, 15, 7)]
    city(level, ground, blocks, 1.0, rng, sizes)
    in_city = len(level.objects)
    suburbs(level, ground, inner, outer, 1.0, rng)
    in_suburbs = len(level.objects) - in_city
    wild(level, ground, inner, options.size, max(0, options.objects - len(level.objects)), rng)
    if options.shift:
        place = re.compile(r"translation: \(([^,]+), ([^,]+), ")
        for rows in level.objects.values():
            key = "bevy_transform::components::transform::Transform"
            rows[key] = place.sub(lambda m: f"translation: ({n(float(m[1]) + options.shift)}, {n(float(m[2]) + options.shift)}, ", rows[key], count=1)
    settings(level, options.shift, not options.no_terrain)
    path = content / "levels" / f"{options.level}.scn.ron"
    if not options.one_file:
        level.whole.add(level.add("Large World", (0, 0, 0), oxide_runtime__mosaic__LargeWorld=f"(loading_range: 256.0, look_ahead: 1.5, cell_size: 64.0, tile_size: {n(TILE)})"))
    level.write(path, not options.one_file)
    registry(content)
    written = [path, *path.parent.glob("*.oxtile"), *(path.parent / f"{options.level}.tiles").glob("*.oxtile")]
    print(f"{path}: {len(level.objects)} objects ({in_city} in the city, {in_suburbs} in the suburbs), {len(written)} files, {sum(file.stat().st_size for file in written) / 1e6:.1f} MB")


if __name__ == "__main__":
    main()
