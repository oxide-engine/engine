"""Makes the content of the template Large World Sample (`templates/large_world`): the valley of
the Landscape template with people living in it. Villages, farms, ruins, camps, watchtowers,
fences and lamps along the roads, as a large world. What fell in the woods, the orchards and the
trees along the roads are made by the graphs of `Content/nature` (docs/procedural.md), drawn in
the editor: here are only the objects that use them.

    python -I tools/large_world/valley.py [--out templates/large_world/Content] [--seed 7] [--no-models]

The heights, the ground and the plants are those of the Landscape template; the terrain is a
copy, made level under the houses, trodden around them and mown in the orchards. The models come
from `valley_models.py`. Axes: X forward, Y right, Z up (docs/axes.md).
"""
import argparse
import json
import math
import random
import re
import struct
import sys
import uuid
from collections import defaultdict
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
import valley_models

ROOT = Path(__file__).resolve().parents[2]
LANDSCAPE = ROOT / "templates/landscape/Content"
LOW, HIGH, SPACING, HALF = -512.0, 1024.0, 2.0, 2048.0
TILE = 256
MEADOW, PATH, ROCK, FOREST, SCREE, STRATA, UNDERGROWTH, FIELD = range(8)
TRANSFORM = "bevy_transform::components::transform::Transform"

# Where the ground is flat enough, how far they reach and how many houses they have.
VILLAGES = [
    ("Alderbrook", -1045, -290, 175, 18), ("Larchfield", -1010, 250, 120, 9), ("Millstead", 190, 505, 120, 12), ("Undercliff", -40, 830, 100, 9),
    ("Highmeadow", 1040, 550, 100, 9), ("Thornwick", 1350, 1000, 90, 8), ("Stonecross", 770, -130, 90, 8), ("Ravensfold", 370, -870, 100, 8),
    ("Westermoor", -1450, -980, 90, 7), ("Pinegate", -700, -1000, 80, 6), ("Fernhollow", -250, -750, 80, 5), ("Ashdown", -200, -350, 90, 6),
    ("Southfell", -1100, 1500, 100, 7), ("Kestrel Rise", -700, -1850, 80, 5), ("Farrow", 1200, -1650, 70, 4), ("Briarton", -480, 1120, 80, 6), ("Cold Spring", -1160, -1200, 70, 4),
]

WEATHER = """(
    name: "Clear Valley",
    icon: PartlyCloudy,
    cloud_coverage: 0.3,
    fog: 0.0015,
    wind: (3.0, 0.0),
    wind_from_sky: true,
    gusts: 0.2,
)
"""


def n(x):
    x = round(float(x), 3)
    return f"{x:.1f}" if x == int(x) else repr(x)


def smooth(t):
    t = np.clip(t, 0, 1)
    return t * t * (3 - 2 * t)


class Terrain:
    def __init__(self, path):
        import zstandard

        data = path.read_bytes()
        _, _, w, h, size = struct.unpack("<4sIIIQ", data[:24])
        raw = np.frombuffer(zstandard.ZstdDecompressor().decompress(data[24:], max_output_size=size), np.uint8)
        count = w * h
        zigzag = raw[:count].astype(np.uint16) | raw[count:2 * count].astype(np.uint16) << 8
        delta = ((zigzag >> 1) ^ (-(zigzag & 1).astype(np.int32)).astype(np.uint16)).reshape(h, w)
        self.heights = LOW + np.cumsum(delta.astype(np.uint32), axis=1).astype(np.uint16).astype(np.float64) * ((HIGH - LOW) / 65535)
        self.weights = raw[2 * count:10 * count].reshape(8, h, w).copy()
        self.plants = raw[10 * count:].tobytes()
        self.side = w

    def write(self, path):
        import zstandard

        values = np.clip((self.heights - LOW) / (HIGH - LOW) * 65535, 0, 65535).round().astype(np.int32)
        delta = np.diff(values, axis=1, prepend=0).astype(np.uint16).astype(np.int16).astype(np.int32)
        zigzag = ((delta << 1) ^ (delta >> 15)).astype(np.uint16)
        raw = (zigzag & 255).astype(np.uint8).tobytes() + (zigzag >> 8).astype(np.uint8).tobytes() + self.weights.tobytes() + self.plants
        path.write_bytes(b"OXTR" + struct.pack("<IIIQ", 1, self.side, self.side, len(raw)) + zstandard.compress(raw, 12))

    def cell(self, x, y):
        gx = min(max((x + HALF) / SPACING, 0), self.side - 1.001)
        gy = min(max((y + HALF) / SPACING, 0), self.side - 1.001)
        return int(gx), int(gy), gx % 1, gy % 1

    def sample(self, field, x, y):
        i, j, fx, fy = self.cell(x, y)
        return float((field[j, i] * (1 - fx) + field[j, i + 1] * fx) * (1 - fy) + (field[j + 1, i] * (1 - fx) + field[j + 1, i + 1] * fx) * fy)

    def at(self, x, y):
        return self.sample(self.heights, x, y)

    def layer(self, layer, x, y):
        return self.sample(self.weights[layer], x, y) / 255

    def normal(self, x, y, reach=1.5):
        dx, dy = (self.at(x + reach, y) - self.at(x - reach, y)) / (2 * reach), (self.at(x, y + reach) - self.at(x, y - reach)) / (2 * reach)
        length = math.sqrt(dx * dx + dy * dy + 1)
        return np.array([-dx, -dy, 1]) / length

    def tilt(self, x, y, reach=3.0):
        """Degrees."""
        return math.degrees(math.acos(min(1.0, self.normal(x, y, reach)[2])))

    def around(self, x, y, reach):
        """The part of the grid near a place: its slices and where its points are from there."""
        i, j = (x + HALF) / SPACING, (y + HALF) / SPACING
        r = reach / SPACING + 1
        rows, columns = slice(max(0, int(j - r)), min(self.side, int(j + r) + 2)), slice(max(0, int(i - r)), min(self.side, int(i + r) + 2))
        v, u = np.mgrid[rows, columns]
        return rows, columns, u * SPACING - HALF - x, v * SPACING - HALF - y

    def paint(self, rows, columns, layer, amount):
        """Puts a layer over the others, `amount` from 0 to 1."""
        part = self.weights[:, rows, columns].astype(np.float32)
        part *= 1 - amount
        part[layer] += 255 * amount
        self.weights[:, rows, columns] = np.clip(part.round(), 0, 255).astype(np.uint8)

    def fell(self, places, radius):
        """A meadow where the woods were, with a ragged edge."""
        places = np.asarray(places, float)
        middle = (places.min(0) + places.max(0)) / 2
        rows, columns, u, v = self.around(*middle, float(np.ptp(places, axis=0).max()) / 2 + radius + 14)
        away = np.full(u.shape, 1e9)
        for x, y in places - middle:
            away = np.minimum(away, np.hypot(u - x, v - y))
        # Bays and points of some ten metres.
        edge = radius + 7 * WAVES[rows, columns] + 2 * NOISE[rows, columns]
        clear = smooth((edge - away) / 4)
        for layer in (FOREST, UNDERGROWTH):
            taken = self.weights[layer, rows, columns] * clear
            self.weights[layer, rows, columns] = (self.weights[layer, rows, columns] - taken).astype(np.uint8)
            self.weights[MEADOW, rows, columns] = np.clip(self.weights[MEADOW, rows, columns] + taken, 0, 255).astype(np.uint8)

    def pad(self, x, y, half, yaw, margin=1.2, blend=7.0):
        """Level ground for a house, and the woods kept off it."""
        reach = math.hypot(*half) + margin + blend
        rows, columns, u, v = self.around(x, y, reach + 8)
        a, b = u * math.cos(yaw) + v * math.sin(yaw), -u * math.sin(yaw) + v * math.cos(yaw)
        away = np.hypot(np.maximum(np.abs(a) - half[0], 0), np.maximum(np.abs(b) - half[1], 0))
        heights = self.heights[rows, columns]
        level = float(np.quantile(heights[away < 1.0], 0.45))
        self.heights[rows, columns] = heights + (level - heights) * smooth(1 - (away - margin) / blend)
        clear = smooth(1 - (away - 7) / 5)
        for layer in (FOREST, UNDERGROWTH):
            taken = self.weights[layer, rows, columns] * clear
            self.weights[layer, rows, columns] = (self.weights[layer, rows, columns] - taken).astype(np.uint8)
            self.weights[MEADOW, rows, columns] = np.clip(self.weights[MEADOW, rows, columns] + taken, 0, 255).astype(np.uint8)
        ragged = NOISE[rows, columns]
        self.paint(rows, columns, PATH, smooth(1.15 - (away + ragged * 2.4) / 3.0))
        return level

    def grade(self, points, width, blend=5.0):
        """The ground of a road: as high as its middle from side to side, without bumps."""
        points = np.asarray(points, float)
        heights = np.array([self.at(*p) for p in points])
        window = max(3, int(14 / max(np.linalg.norm(points[1] - points[0]), 0.1)) | 1)
        padded = np.pad(heights, window // 2, mode="edge")
        heights = np.convolve(padded, np.ones(window) / window, mode="valid")
        reach = width / 2 + blend
        for start in range(0, len(points), 40):
            part, level = points[start:start + 48], heights[start:start + 48]
            middle = (part.min(0) + part.max(0)) / 2
            rows, columns, u, v = self.around(*middle, float(np.ptp(part, axis=0).max()) / 2 + reach)
            away = np.hypot(u[..., None] + middle[0] - part[:, 0], v[..., None] + middle[1] - part[:, 1])
            nearest = away.argmin(-1)
            # The ends of a stretch belong to the next one too: only what is beside it counts.
            t = smooth(1 - (away.min(-1) - width / 2) / blend)
            if start:
                t = np.where(nearest == 0, 0, t)
            if start + 48 < len(points):
                t = np.where(nearest >= 40, 0, t)
            old = self.heights[rows, columns]
            self.heights[rows, columns] = old + (level[nearest] - old) * t

    def route(self, start, goal, side=8.0, spare=160.0):
        """The way with the least climbing from a place to another."""
        import heapq

        start, goal = np.asarray(start, float), np.asarray(goal, float)
        low = np.maximum(np.minimum(start, goal) - spare, -HALF + 24)
        high = np.minimum(np.maximum(start, goal) + spare, HALF - 24)
        columns, rows = (int(v) + 1 for v in (high - low) / side)
        heights = np.array([[self.at(low[0] + i * side, low[1] + j * side) for i in range(columns)] for j in range(rows)])
        cell = lambda p: tuple(int(round(v)) for v in (p - low) / side)
        first, last = cell(start), cell(goal)
        cost, before, queue = {first: 0.0}, {}, [(0.0, first)]
        while queue:
            so_far, here = heapq.heappop(queue)
            if here == last:
                break
            if so_far > cost[here]:
                continue
            for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1), (2, 1), (2, -1), (-2, 1), (-2, -1), (1, 2), (1, -2), (-1, 2), (-1, -2)):
                there = here[0] + dx, here[1] + dy
                if not (0 <= there[0] < columns and 0 <= there[1] < rows):
                    continue
                long = side * math.hypot(dx, dy)
                climb = abs(heights[there[1], there[0]] - heights[here[1], here[0]]) / long
                total = so_far + long * (1 + (climb / 0.09) ** 2)
                if total < cost.get(there, 1e18):
                    cost[there], before[there] = total, here
                    heapq.heappush(queue, (total, there))
        way = [last]
        while way[-1] in before:
            way.append(before[way[-1]])
        points = low + np.array(way[::-1], float) * side
        points[0], points[-1] = start, goal
        return points

    def track(self, points, width, strength=1.0):
        """Trodden ground along a line."""
        for x, y in points:
            rows, columns, u, v = self.around(x, y, width + 4)
            away = np.hypot(u, v) + NOISE[rows, columns] * 0.9
            self.paint(rows, columns, PATH, strength * smooth(1 - (away - width * 0.35) / (width * 0.8)))


def make_noise(side, seed=1, sizes=((6, 0.6), (2, 0.4))):
    """From -1 to 1. `sizes`: how many points of the grid a bump takes, and how much it is worth."""
    rng = np.random.default_rng(seed)
    out = np.zeros((side, side), np.float32)
    for size, weight in sizes:
        cells = side // size
        grid = rng.uniform(-1, 1, (cells + 2, cells + 2)).astype(np.float32)
        at = np.arange(side) * cells / side
        i, t = at.astype(int), at % 1
        t = t * t * (3 - 2 * t)
        top = grid[np.ix_(i, i)] * (1 - t) + grid[np.ix_(i, i + 1)] * t
        low = grid[np.ix_(i + 1, i)] * (1 - t) + grid[np.ix_(i + 1, i + 1)] * t
        out += weight * (top * (1 - t[:, None]) + low * t[:, None])
    return out


NOISE = make_noise(2049)
WAVES = make_noise(2049, 2, ((12, 1.0),))


# The roads: the lines in the middle of what is painted with the layer Path.


def thin(mask):
    """Zhang and Suen's: what is left is one point wide."""
    m = np.pad(mask, 1).astype(np.uint8)
    while True:
        changed = False
        for step in (0, 1):
            p = [np.roll(m, shift, (0, 1)) for shift in ((1, 0), (1, -1), (0, -1), (-1, -1), (-1, 0), (-1, 1), (0, 1), (1, 1))]
            around = sum(q.astype(np.int8) for q in p)
            turns = sum(((p[k] == 0) & (p[(k + 1) % 8] == 1)).astype(np.int8) for k in range(8))
            sides = (p[0] * p[2] * p[4] == 0) & (p[2] * p[4] * p[6] == 0) if step == 0 else (p[0] * p[2] * p[6] == 0) & (p[0] * p[4] * p[6] == 0)
            gone = (m == 1) & (around >= 2) & (around <= 6) & (turns == 1) & sides
            if gone.any():
                m[gone] = 0
                changed = True
        if not changed:
            return m[1:-1, 1:-1].astype(bool)


class Road:
    """A line with a point every metre and a half, and how wide it is there."""

    STEP = 1.5

    def __init__(self, points, width):
        points = np.asarray(points, float)
        for _ in range(4):
            points[1:-1] = (points[:-2] + 2 * points[1:-1] + points[2:]) / 4
        along = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(points, axis=0), axis=1))])
        at = np.arange(0, along[-1], self.STEP)
        self.points = np.stack([np.interp(at, along, points[:, k]) for k in (0, 1)], -1)
        self.width = np.interp(at, along, width)
        ahead = np.gradient(self.points, axis=0) if len(self.points) > 1 else np.array([[1.0, 0.0]])
        self.ahead = ahead / np.maximum(np.linalg.norm(ahead, axis=1, keepdims=True), 1e-6)
        self.length = along[-1]

    @classmethod
    def through(cls, points, width):
        """A new one, along a few points."""
        points = np.asarray(points, float)
        along = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(points, axis=0), axis=1))])
        at = np.linspace(0, along[-1], max(4, int(along[-1] / 5)))
        points = np.stack([np.interp(at, along, points[:, k]) for k in (0, 1)], -1)
        for _ in range(6):
            points[1:-1] = (points[:-2] + 2 * points[1:-1] + points[2:]) / 4
        return cls(points, np.full(len(points), width))

    def beside(self, k, side, off):
        """A point at the side of the road, `off` metres from its border."""
        out = np.array([-self.ahead[k][1], self.ahead[k][0]]) * side
        return self.points[k] + out * (self.width[k] / 2 + off), out


def find_roads(terrain):
    import cv2

    mask = cv2.GaussianBlur(terrain.weights[PATH].astype(np.float32) / 255, (0, 0), 0.9) > 0.34
    count, labels, stats, _ = cv2.connectedComponentsWithStats(mask.astype(np.uint8), connectivity=8)
    big = np.isin(labels, [k for k in range(1, count) if stats[k, cv2.CC_STAT_AREA] > 60])
    away = cv2.distanceTransform(big.astype(np.uint8), cv2.DIST_L2, 5)
    line = thin(big)
    pixels = {(int(i), int(j)) for j, i in zip(*np.nonzero(line))}
    near = lambda p: [q for q in ((p[0] + dx, p[1] + dy) for dx, dy in ((1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1))) if q in pixels]
    nodes = {p for p in pixels if len(near(p)) != 2}
    seen, roads = set(), []
    for start in sorted(nodes):
        for first in near(start):
            if (start, first) in seen:
                continue
            chain, before, here = [start], start, first
            while True:
                chain.append(here)
                seen.add((before, here))
                if here in nodes:
                    break
                ahead = [q for q in near(here) if q != before and q not in chain[-3:]]
                if not ahead:
                    break
                before, here = here, ahead[0]
            seen.add((here, before))
            if len(chain) > 14:
                points = np.array(chain, float) * SPACING - HALF
                roads.append(Road(points, [min(max(2.0, away[j, i] * 2 * SPACING - 1.0), 9.0) for i, j in chain]))
    return roads


# The level.


def quaternion(axes):
    """Of three axes, as rows."""
    m = np.asarray(axes, float).T
    trace = m[0, 0] + m[1, 1] + m[2, 2]
    if trace > 0:
        s = math.sqrt(trace + 1) * 2
        q = ((m[2, 1] - m[1, 2]) / s, (m[0, 2] - m[2, 0]) / s, (m[1, 0] - m[0, 1]) / s, s / 4)
    else:
        i = int(np.argmax([m[0, 0], m[1, 1], m[2, 2]]))
        j, k = (i + 1) % 3, (i + 2) % 3
        s = math.sqrt(max(m[i, i] - m[j, j] - m[k, k] + 1, 1e-12)) * 2
        q = [0.0] * 4
        q[i], q[3] = s / 4, (m[k, j] - m[j, k]) / s
        q[j], q[k] = (m[j, i] + m[i, j]) / s, (m[k, i] + m[i, k]) / s
    return tuple(round(v, 5) + 0.0 for v in q)


def upright(yaw):
    return quaternion([(math.cos(yaw), math.sin(yaw), 0), (-math.sin(yaw), math.cos(yaw), 0), (0, 0, 1)])


def leaning(yaw, normal, amount=1.0):
    """Turned by `yaw`, its top along the normal of the ground."""
    up = np.array([0, 0, 1]) * (1 - amount) + np.asarray(normal) * amount
    up = up / np.linalg.norm(up)
    front = np.array([math.cos(yaw), math.sin(yaw), 0])
    front = front - up * front.dot(up)
    front = front / np.linalg.norm(front)
    return quaternion([front, np.cross(up, front), up])


class World:
    def __init__(self, terrain, roads, seed, bounds):
        self.terrain, self.roads, self.bounds = terrain, roads, bounds
        self.rng = random.Random(seed)
        self.numbers = random.Random(seed ^ 0x5EED)
        self.objects, self.whole = {}, set()
        self.names = defaultdict(int)
        self.taken = defaultdict(list)
        self.know_roads()

    def know_roads(self):
        self.road_points = np.concatenate([road.points for road in self.roads])
        self.road_of = np.concatenate([np.stack([np.full(len(road.points), k), np.arange(len(road.points))], -1) for k, road in enumerate(self.roads)])

    def new_road(self, points, width):
        road = Road.through(points, width)
        self.terrain.grade(road.points, width)
        self.terrain.track(road.points, width)
        self.roads.append(road)
        self.know_roads()

    # What is where.

    def take(self, x, y, r):
        self.taken[(int(x // 32), int(y // 32))].append((x, y, r))

    def free(self, x, y, r):
        i, j = int(x // 32), int(y // 32)
        return all(math.hypot(x - a, y - b) > r + c for di in (-1, 0, 1) for dj in (-1, 0, 1) for a, b, c in self.taken.get((i + di, j + dj), ()))

    def nearest_road(self, x, y):
        away = np.hypot(self.road_points[:, 0] - x, self.road_points[:, 1] - y)
        k = int(away.argmin())
        road, index = self.road_of[k]
        return self.roads[road], int(index), float(away[k])

    def inside(self, x, y, edge=30):
        return max(abs(x), abs(y)) < HALF - edge

    # Objects.

    def number(self):
        while True:
            number = self.numbers.getrandbits(53)
            if number & 0xFFFFFFFF and number not in self.objects:
                return number

    def put(self, name, model, x, y, turn=0.0, up=0.0, scale=1.0, folder="", rotation=None, z=None, **components):
        if not self.inside(x, y, 2):
            return None
        self.names[name] += 1
        scale = scale if isinstance(scale, tuple) else (scale,) * 3
        z = self.terrain.at(x, y) if z is None else z
        rotation = rotation or upright(turn)
        rows = {
            "bevy_camera::visibility::Visibility": "Inherited",
            "bevy_ecs::name::Name": json.dumps(f"{name} {self.names[name]}"),
            TRANSFORM: f"(translation: ({n(x)}, {n(y)}, {n(z + up)}), rotation: ({', '.join(repr(float(v)) for v in rotation)}), scale: ({', '.join(map(n, scale))}))",
            "oxide_runtime::instances::AssetInstance": f'(path: "{model if "/" in model else "village/" + model}.gltf")',
        }
        if folder:
            rows["oxide_runtime::folders::EditorFolder"] = f'(path: "{folder}")'
        rows.update({key.replace("__", "::"): value for key, value in components.items()})
        number = self.number()
        self.objects[number] = rows
        return number

    def line(self, name, models, points, folder, offset=0.0):
        """Pieces of three metres, one after the other, on the ground."""
        put = 0
        for a, b in zip(points[:-1], points[1:]):
            a3, b3 = (np.array([*p, self.terrain.at(*p)]) for p in (a, b))
            middle, along = (a3 + b3) / 2, b3 - a3
            length = np.linalg.norm(along)
            if length < 1.2 or abs(along[2]) > 0.75 * np.linalg.norm(along[:2]):
                continue
            along /= length
            out = np.cross(along, (0, 0, 1))
            out /= np.linalg.norm(out)
            self.put(name, self.rng.choice(models), middle[0], middle[1], z=middle[2] + offset, scale=(1.0, length / 3.0, 1.0), rotation=quaternion([out, along, np.cross(out, along)]), folder=folder)
            put += 1
        return put


def loop(x, y, long, wide, yaw, wobble, rng):
    """A closed line with a point every three metres, around a field."""
    corners_ = []
    for k in range(48):
        a = math.tau * k / 48
        c, s = math.cos(a), math.sin(a)
        r = 1 / (abs(c / long) ** 4 + abs(s / wide) ** 4) ** 0.25
        r *= 1 + wobble * math.sin(2 * a + rng) + wobble * 0.6 * math.sin(3 * a + 2 * rng)
        u, v = r * c, r * s
        corners_.append((x + u * math.cos(yaw) - v * math.sin(yaw), y + u * math.sin(yaw) + v * math.cos(yaw)))
    corners_.append(corners_[0])
    points = np.array(corners_)
    along = np.concatenate([[0], np.cumsum(np.linalg.norm(np.diff(points, axis=0), axis=1))])
    count = round(along[-1] / 3.0)
    at = np.linspace(0, along[-1], count + 1)
    return np.stack([np.interp(at, along, points[:, k]) for k in (0, 1)], -1)


HOUSES = ["house_stone_large", "house_timber", "house_plaster", "house_white", "house_small", "house_cottage"]


def fits(world, model, x, y, yaw, most=2.2, margin=1.0):
    """Whether a house can stand there; its half sizes."""
    low, high = world.bounds[model]
    half = (float(high[0] - low[0]) / 2, float(high[1] - low[1]) / 2)
    cx, cy = float(high[0] + low[0]) / 2, float(high[1] + low[1]) / 2
    x, y = x + cx * math.cos(yaw) - cy * math.sin(yaw), y + cx * math.sin(yaw) + cy * math.cos(yaw)
    heights = []
    for a in np.linspace(-1, 1, 5):
        for b in np.linspace(-1, 1, 5):
            u, v = a * (half[0] + margin), b * (half[1] + margin)
            px, py = x + u * math.cos(yaw) - v * math.sin(yaw), y + u * math.sin(yaw) + v * math.cos(yaw)
            if not world.inside(px, py):
                return None
            if abs(a) == abs(b) == 1:
                road, k, away = world.nearest_road(px, py)
                if away < road.width[k] / 2 + 1.5:
                    return None
            heights.append(world.terrain.at(px, py))
    return (x, y, half) if max(heights) - min(heights) < most else None


def place_house(world, name, model, x, y, yaw, folder, spare=2.0):
    found = fits(world, model, x, y, yaw)
    if not found:
        return False
    cx, cy, half = found
    r = math.hypot(*half) * 0.86
    if not world.free(cx, cy, r + spare):
        return False
    world.take(cx, cy, r)
    level = world.terrain.pad(cx, cy, half, yaw)
    world.put(name, model, x, y, yaw, z=level + 0.12, folder=folder)
    return True


def yard(world, model, x, y, yaw, folder):
    """What people keep around a house."""
    rng, terrain = world.rng, world.terrain
    low, high = world.bounds[model]

    def beside(what, model, u, v, turn, r=0.6, **more):
        px, py = x + u * math.cos(yaw) - v * math.sin(yaw), y + u * math.sin(yaw) + v * math.cos(yaw)
        if world.free(px, py, r * 0.4) or more.pop("anyway", False):
            world.put(what, model, px, py, yaw + turn, folder=folder, **more)
            world.take(px, py, r * 0.5)
            return px, py

    front, back, left, right = float(high[0]) - 0.9, float(low[0]) + 0.9, float(low[1]) + 0.9, float(high[1]) - 0.9
    if rng.random() < 0.8:
        side = rng.choice([-1, 1])
        wall = right if side > 0 else left
        beside("Woodpile", "woodpile", rng.uniform(-2, 1.5), wall + side * 0.55, side * math.pi / 2, 1.2, anyway=True)
    if rng.random() < 0.6:
        beside("Bench", "bench", front + 0.45, rng.choice([-1, 1]) * rng.uniform(2.0, max(2.1, right - 1.2)), 0.0, 0.8, anyway=True)
    for _ in range(rng.randrange(1, 5)):
        what = rng.choice(["barrel", "barrel", "crate", "sacks"])
        moves = {"oxide_physics__components__RigidBody": "Dynamic"} if what in ("barrel", "crate") and rng.random() < 0.35 else {}
        side = rng.choice([left - 0.5, right + 0.5])
        beside(what.title(), what, rng.uniform(back, front), side, rng.uniform(0, 6), 0.5, up=0.03 if moves else 0.0, **moves)
    if rng.random() < 0.45:
        beside("Cart", "cart", front + rng.uniform(2.0, 4.0), rng.uniform(left, right), rng.uniform(0, 6), 1.6)
    if rng.random() < 0.3:
        beside("Beehives", "beehives", back - rng.uniform(3, 6), rng.uniform(left, right), rng.uniform(-0.5, 0.5) + math.pi, 1.2)
    if rng.random() < 0.25:
        beside("Trough", "trough", front + 1.6, right + 1.0, math.pi / 2, 1.2)
    if rng.random() < 0.55:
        # A kitchen garden behind it.
        long, wide = rng.uniform(4.5, 7.5), rng.uniform(3.5, 5.5)
        u = back - long - 1.2
        px, py = x + u * math.cos(yaw), y + u * math.sin(yaw)
        if terrain.tilt(px, py, 6) < 14 and terrain.layer(PATH, px, py) < 0.4 and world.free(px, py, max(long, wide) * 0.8):
            world.take(px, py, max(long, wide))
            world.line("Picket Fence", ["fence_picket"], loop(px, py, long, wide, yaw, 0.0, 0.0)[:-1], folder)
            if rng.random() < 0.5:
                world.put("Scarecrow", "scarecrow", px, py, rng.uniform(0, 6), folder=folder)
            for _ in range(rng.randrange(2, 5)):
                world.put("Shrub", "foliage/shrub", px + rng.uniform(-3, 3), py + rng.uniform(-2, 2), rng.uniform(0, 6), scale=rng.uniform(0.5, 0.8), folder=folder)


def street(world, cx, cy, reach):
    """A village where no road passes gets one: a street where the ground is most level, and the
    way to it from the nearest road."""
    terrain = world.terrain
    road, k, away = world.nearest_road(cx, cy)
    if away < 0.45 * reach:
        return
    middle = np.array([cx, cy], float)
    best = None
    for angle in np.linspace(0, math.pi, 37)[:-1]:
        ahead = np.array([math.cos(angle), math.sin(angle)])
        ends, worst = [], 0.0
        for way in (1, -1):
            # As far as it stays level.
            r = 12.0
            while r < reach * 0.95 and abs(terrain.at(*(middle + ahead * way * (r + 12))) - terrain.at(*(middle + ahead * way * r))) < 1.3:
                r += 12
            ends.append(middle + ahead * way * r)
            worst += r
        if best is None or worst > best[0]:
            best = (worst, ends)
    a, b = best[1]
    points = np.concatenate([terrain.route(a, middle, spare=50), terrain.route(middle, b, spare=50)[1:]])
    world.new_road(points, 4.8)
    # From the end, or the middle, that is nearer to the others.
    road, k = min(((road, int(np.hypot(*(road.points - p).T).argmin()), p) for road in world.roads[:-1] for p in (a, b, middle)), key=lambda found: np.hypot(*(found[0].points[found[1]] - found[2])))[:2]
    goal = min((a, b, middle), key=lambda p: np.hypot(*(road.points[k] - p)))
    world.new_road(terrain.route(road.points[k], goal), 4.2)


def village(world, name, cx, cy, reach, count):
    rng, terrain = world.rng, world.terrain
    street(world, cx, cy, reach)
    folder = f"Villages/{name}"
    models = HOUSES * (count // len(HOUSES) + 2)
    rng.shuffle(models)
    built, tries, houses = 0, 0, []
    if count >= 9:
        # A chapel where there is room for it.
        for _ in range(400):
            a, r = rng.uniform(0, math.tau), rng.uniform(0, reach * 0.6)
            x, y = cx + r * math.cos(a), cy + r * math.sin(a)
            road, k, away = world.nearest_road(x, y)
            yaw = math.atan2(road.points[k][1] - y, road.points[k][0] - x) if away < 60 else rng.uniform(0, math.tau)
            if away > 12 and place_house(world, "Chapel", "chapel", x, y, yaw, folder, 6.0):
                built += 1
                houses.append((x, y))
                break
    while built < count and tries < 6000:
        tries += 1
        a, r = rng.uniform(0, math.tau), reach * math.sqrt(rng.random())
        x, y = cx + r * math.cos(a), cy + r * math.sin(a)
        road, k, away = world.nearest_road(x, y)
        border = away - road.width[k] / 2
        # Along the road first, then behind.
        if border < 6 or border > (16 if tries < 2500 else 45):
            continue
        yaw = math.atan2(road.points[k][1] - y, road.points[k][0] - x)
        if border > 24:
            yaw = rng.uniform(0, math.tau)
        yaw += rng.uniform(-0.12, 0.12)
        model = models[built]
        if not place_house(world, "House", model, x, y, yaw, folder):
            continue
        built += 1
        houses.append((x, y))
        # From the door to the road.
        door = np.array([x, y]) + (float(world.bounds[model][1][0]) - 0.6) * np.array([math.cos(yaw), math.sin(yaw)])
        goal = road.points[k] if away < 60 else door + 6 * np.array([math.cos(yaw), math.sin(yaw)])
        steps = max(2, int(np.linalg.norm(goal - door) / 1.2))
        terrain.track([door + (goal - door) * t for t in np.linspace(0, 1, steps)], 1.6, 0.92)
        yard(world, model, x, y, yaw, folder)
    if not houses:
        return 0

    # The woods begin behind the houses.
    terrain.fell(houses, 24)
    for road in world.roads:
        near = road.points[np.hypot(*(road.points - (cx, cy)).T) < reach + 10]
        for start in range(0, len(near), 30):
            if np.hypot(*(np.array(houses)[:, None] - near[None, start:start + 31]).T).min() < 40:
                terrain.fell(near[start:start + 31:3], 13)

    # The square: a well, tables and the market, on the side of the road where they fit.
    road, k, _ = world.nearest_road(cx, cy)
    for _ in range(500):
        x, y = cx + rng.gauss(0, reach * 0.35), cy + rng.gauss(0, reach * 0.35)
        road, k, away = world.nearest_road(x, y)
        r = 9.5 if count >= 8 else 6
        if away < r + 2 or away > r + 16 or terrain.tilt(x, y, 7) > 7 or not world.free(x, y, r):
            continue
        terrain.pad(x, y, (r * 0.62, r * 0.62), 0.0, margin=2.0, blend=9.0)
        rows, columns, u, v = terrain.around(x, y, r + 5)
        terrain.paint(rows, columns, PATH, smooth(1 - (np.hypot(u, v) + NOISE[rows, columns] * 2.5 - r + 1) / 3))
        terrain.track([np.array([x, y]) + (road.points[k] - (x, y)) * t for t in np.linspace(0, 1, 14)], 3.0)
        world.put("Well", "well", x, y, rng.uniform(0, 6), folder=folder)
        if count >= 8:
            start = rng.uniform(0, 6)
            for j in range(5):
                a = start + j * 0.72
                world.put("Market Stall", ["stall_red", "stall_blue"][j % 2], x + 6.8 * math.cos(a), y + 6.8 * math.sin(a), a + math.pi, folder=folder)
                for _ in range(rng.randrange(1, 4)):
                    b = a + rng.uniform(-0.22, 0.22)
                    world.put(what := rng.choice(["Crate", "Barrel", "Sacks"]), what.lower(), x + 8.8 * math.cos(b), y + 8.8 * math.sin(b), rng.uniform(0, 6), folder=folder)
            for j in range(2):
                a = start + 3.9 + j * 0.8
                world.put("Table", "table", x + 6 * math.cos(a), y + 6 * math.sin(a), rng.uniform(0, 6), folder=folder)
        world.take(x, y, r)
        break

    # Lamps along the road, a barn or two, and fields.
    for road in world.roads:
        inside = np.hypot(road.points[:, 0] - cx, road.points[:, 1] - cy) < reach + 25
        for j, k in enumerate(np.nonzero(inside)[0][8::15]):
            p, out = road.beside(k, 1 if j % 2 else -1, 0.9)
            if world.free(*p, 0.4) and terrain.layer(PATH, *p) < 0.75:
                world.put("Lamp", "lamp", *p, math.atan2(-out[1], -out[0]), folder=folder)
                world.take(*p, 0.5)
    for _ in range(1 + count // 6):
        for _ in range(300):
            a, r = rng.uniform(0, math.tau), rng.uniform(0.7, 1.3) * reach
            x, y, yaw = cx + r * math.cos(a), cy + r * math.sin(a), rng.uniform(0, math.tau)
            model = rng.choice(["barn_large", "barn_small"])
            if world.nearest_road(x, y)[2] > 14 and place_house(world, "Barn", model, x, y, yaw, folder, 5.0):
                front = np.array([x, y]) + 10 * np.array([math.cos(yaw), math.sin(yaw)])
                for _ in range(rng.randrange(2, 6)):
                    p = front + (rng.uniform(-3, 4), rng.uniform(-6, 6))
                    if world.free(*p, 0.8):
                        world.put("Hay Bale", "hay_bale", *p, rng.uniform(0, 6), folder=folder)
                        world.take(*p, 0.8)
                pasture(world, x - 26 * math.cos(yaw), y - 26 * math.sin(yaw), yaw, folder)
                break
    for _ in range(2 + count // 5):
        a, r = rng.uniform(0, math.tau), rng.uniform(0.8, 1.7) * reach
        field(world, cx + r * math.cos(a), cy + r * math.sin(a), folder)
    return built


def pasture(world, x, y, yaw, folder):
    rng, terrain = world.rng, world.terrain
    long, wide = rng.uniform(18, 34), rng.uniform(15, 28)
    if terrain.tilt(x, y, 14) > 17:
        return
    points = [p for p in loop(x, y, long, wide, yaw, 0.06, rng.uniform(0, 6))]
    ok = [world.free(*p, 0.6) and terrain.layer(PATH, *p) < 0.4 and terrain.layer(FOREST, *p) < 0.4 for p in points]
    run = []
    for p, good in zip(points, ok):
        if good:
            run.append(p)
        else:
            world.line("Fence", ["fence_a", "fence_b"], run, folder)
            run = []
    world.line("Fence", ["fence_a", "fence_b"], run, folder)
    if world.free(x, y, 1.5):
        world.put("Trough", "trough", x, y, rng.uniform(0, 6), folder=folder)
        world.take(x, y, 1.5)


def field(world, x, y, folder):
    """Hay put up to dry, in rows."""
    rng, terrain = world.rng, world.terrain
    yaw, bales = rng.uniform(0, math.tau), rng.random() < 0.4
    if not world.inside(x, y, 60) or terrain.tilt(x, y, 14) > 16:
        return
    for i in range(-3, 4):
        for j in range(-2, 3):
            u, v = i * 7.5 + rng.uniform(-1, 1), j * 8.5 + rng.uniform(-1, 1)
            px, py = x + u * math.cos(yaw) - v * math.sin(yaw), y + u * math.sin(yaw) + v * math.cos(yaw)
            if terrain.layer(MEADOW, px, py) < 0.7 or not world.free(px, py, 2.0) or rng.random() < 0.12:
                continue
            if bales:
                world.put("Hay Bale", "hay_bale", px, py, rng.uniform(0, 6), folder=folder, rotation=leaning(rng.uniform(0, 6), terrain.normal(px, py)))
            else:
                world.put("Hay", "hay_pole", px, py, rng.uniform(0, 6), up=-0.1, scale=rng.uniform(0.85, 1.1), folder=folder)
            world.take(px, py, 1.0)


def along_roads(world):
    rng, terrain = world.rng, world.terrain
    since = dict(shrine=400.0, bench=100.0, logs=150.0, sign=300.0)
    for road in world.roads:
        k = 0
        while k < len(road.points) - 4:
            long = int(rng.uniform(24, 100) / Road.STEP)
            end = min(k + long, len(road.points) - 1)
            middle = road.points[(k + end) // 2]
            forest = terrain.layer(FOREST, *middle) + terrain.layer(UNDERGROWTH, *middle)
            zone = f"Roads/{int((middle[0] + HALF) // 1024)}-{int((middle[1] + HALF) // 1024)}"
            choice = rng.random() * (1.9 if forest > 0.5 else 1.0)
            for side, wanted in ((-1, choice < 0.42), (1, 0.3 < choice < 0.68)):
                if not wanted:
                    continue
                walls = rng.random() < 0.38
                run = []
                for j in range(k, end, 2):
                    p, _ = road.beside(j, side, 1.4)
                    good = world.inside(*p, 8) and world.free(*p, 0.5) and terrain.layer(PATH, *p) < 0.45 and terrain.tilt(*p, 2) < 34
                    if good:
                        run.append(p)
                    if (not good or j + 2 >= end) and run:
                        if len(run) > 2:
                            world.line("Stone Wall" if walls else "Fence", ["stone_wall_a", "stone_wall_b"] if walls else ["fence_a", "fence_b"], run, zone)
                            for q in run:
                                world.take(*q, 0.7)
                        run = []
            for what in since:
                since[what] += (end - k) * Road.STEP
            k = end
            p, out = road.beside(k, rng.choice([-1, 1]), 1.6)
            if not world.inside(*p, 8) or not world.free(*p, 0.9) or terrain.layer(PATH, *p) > 0.6 or terrain.tilt(*p, 2) > 24:
                continue
            face = math.atan2(-out[1], -out[0])
            if since["shrine"] > 800:
                world.put("Shrine", "shrine", *p, face, folder=zone)
                since["shrine"] = 0
            elif since["logs"] > 260 and forest > 0.4:
                q = p + out * 2.2
                if world.free(*q, 2.6):
                    world.put("Log Stack", "log_stack", *q, folder=zone, rotation=leaning(face + math.pi / 2, terrain.normal(*q)))
                    world.take(*q, 2.6)
                    since["logs"] = 0
            elif since["sign"] > 550:
                world.put("Signpost", rng.choice(["signpost_a", "signpost_b"]), *p, face + rng.uniform(-0.3, 0.3), folder=zone)
                since["sign"] = 0
            elif since["bench"] > 240:
                world.put("Bench", "bench", *p, face, folder=zone)
                since["bench"] = 0
            elif terrain.at(*p) > 240 and road.width[k] < 5:
                world.put("Cairn", "cairn", *p, rng.uniform(0, 6), folder=zone)
            else:
                continue
            world.take(*p, 0.9)


def ruins(world, count):
    rng, terrain, made, tries = world.rng, world.terrain, 0, 0
    places = []
    while made < count and tries < 20000:
        tries += 1
        x, y = rng.uniform(-1900, 1900), rng.uniform(-1900, 1900)
        if terrain.tilt(x, y, 9) > 9 or terrain.layer(PATH, x, y) > 0.3 or not world.free(x, y, 16) or any(math.hypot(x - v[1], y - v[2]) < v[3] + 140 for v in VILLAGES) or any(math.hypot(x - a, y - b) < 500 for a, b in places):
            continue
        yaw, folder = rng.uniform(0, math.tau), f"Ruins/{made + 1}"
        places.append((x, y))
        made += 1
        for what, u, v, turn in (("ruin_tower", 9, -7, 2.4), ("ruin_corner", -9.5, -7.5, 0.0), ("ruin_wall", 0, -7.2, math.pi / 2), ("ruin_window", -9.2, 1.5, math.pi), ("ruin_wall", -5, 7.4, -math.pi / 2), ("ruin_window", 2.5, 7.4, math.pi / 2), ("ruin_rubble", 1, 1, 0.5), ("ruin_rubble", 8, 4, 2.0)):
            px, py = x + u * math.cos(yaw) - v * math.sin(yaw), y + u * math.sin(yaw) + v * math.cos(yaw)
            world.put(what.replace("_", " ").title(), what, px, py, yaw + turn, up=-0.12, folder=folder)
        rows, columns, u, v = terrain.around(x, y, 26)
        clear = smooth(1 - (np.hypot(u, v) - 14) / 8)
        for layer in (FOREST, UNDERGROWTH):
            taken = terrain.weights[layer, rows, columns] * clear
            terrain.weights[layer, rows, columns] = (terrain.weights[layer, rows, columns] - taken).astype(np.uint8)
            terrain.weights[MEADOW, rows, columns] = np.clip(terrain.weights[MEADOW, rows, columns] + taken, 0, 255).astype(np.uint8)
        world.take(x, y, 16)
    return made


def camps(world, count):
    rng, terrain, made, tries = world.rng, world.terrain, 0, 0
    while made < count and tries < 20000:
        tries += 1
        x, y = rng.uniform(-1900, 1900), rng.uniform(-1900, 1900)
        away = world.nearest_road(x, y)[2]
        if not 14 < away < 70 or terrain.tilt(x, y, 7) > 8 or not world.free(x, y, 8) or any(math.hypot(x - v[1], y - v[2]) < v[3] + 60 for v in VILLAGES):
            continue
        made += 1
        folder = f"Camps/{made}"
        rows, columns, u, v = terrain.around(x, y, 14)
        terrain.paint(rows, columns, PATH, 0.9 * smooth(1 - (np.hypot(u, v) + NOISE[rows, columns] * 2 - 5) / 4))
        world.put("Campfire", "campfire", x, y, folder=folder)
        start = rng.uniform(0, 6)
        for j in range(rng.randrange(1, 4)):
            a = start + j * 1.15
            world.put("Tent", rng.choice(["tent_green", "tent_canvas"]), x + 4.6 * math.cos(a), y + 4.6 * math.sin(a), a + math.pi + rng.uniform(-0.2, 0.2), folder=folder)
        for j, what in enumerate(rng.sample(["crate", "barrel", "sacks", "table", "bench", "bench", "cart"], 4)):
            a, r = start - 0.9 - j * 0.7, 3.0 if what == "bench" else rng.uniform(3.8, 5.5)
            world.put(what.title(), what, x + r * math.cos(a), y + r * math.sin(a), a + (math.pi if what == "bench" else rng.uniform(0, 6)), folder=folder)
        world.take(x, y, 8)
    return made


def lonely(world, cabins, towers):
    """Cabins in the woods and watchtowers on the heights."""
    rng, terrain = world.rng, world.terrain
    made = tries = 0
    while made < cabins and tries < 20000:
        tries += 1
        x, y, yaw = rng.uniform(-1850, 1850), rng.uniform(-1850, 1850), rng.uniform(0, math.tau)
        road, k, away = world.nearest_road(x, y)
        if not 12 < away < 90 or terrain.layer(FOREST, x, y) + terrain.layer(UNDERGROWTH, x, y) < 0.5 or any(math.hypot(x - v[1], y - v[2]) < v[3] + 90 for v in VILLAGES):
            continue
        yaw = math.atan2(road.points[k][1] - y, road.points[k][0] - x)
        folder = f"Woods/Cabin {made + 1}"
        if not place_house(world, "Cabin", "cabin", x, y, yaw, folder, 4.0):
            continue
        made += 1
        door = np.array([x, y]) + 3.4 * np.array([math.cos(yaw), math.sin(yaw)])
        terrain.track([door + (road.points[k] - door) * t for t in np.linspace(0, 1, max(4, int(away)))], 1.4, 0.9)
        aside = np.array([-math.sin(yaw), math.cos(yaw)])
        world.put("Woodpile", "woodpile", *(np.array([x, y]) + aside * 3.0), yaw + math.pi / 2, folder=folder)
        world.put("Bench", "bench", *(door + aside * 1.7 - 0.4 * np.array([math.cos(yaw), math.sin(yaw)])), yaw, folder=folder)
        q = np.array([x, y]) - aside * 6.5
        if world.free(*q, 2.5):
            world.put("Log Stack", "log_stack", *q, folder=folder, rotation=leaning(yaw, terrain.normal(*q)))
        for _ in range(3):
            p = door + aside * rng.uniform(-3.5, -1.6) + rng.uniform(-0.5, 1.0)
            world.put(what := rng.choice(["Crate", "Barrel", "Sacks"]), what.lower(), *p, rng.uniform(0, 6), folder=folder)
    # The highest places around that are not a cliff.
    found = []
    coarse = terrain.heights[::25, ::25]
    order = np.argsort(-coarse, axis=None)
    prominent = []
    for index in order:
        j, i = np.unravel_index(index, coarse.shape)
        near = coarse[max(0, j - 5):j + 6, max(0, i - 5):i + 6]
        if coarse[j, i] == near.max():
            prominent.append((i * 50.0 - HALF, j * 50.0 - HALF))
    rng.shuffle(prominent)
    for px, py in prominent:
        if len(found) == towers:
            break
        for _ in range(60):
            x, y = px + rng.gauss(0, 14), py + rng.gauss(0, 14)
            if world.inside(x, y, 120) and terrain.tilt(x, y, 4) < 11 and world.free(x, y, 4) and all(math.hypot(x - a, y - b) > 600 for a, b in found):
                found.append((x, y))
                yaw = rng.uniform(0, math.tau)
                world.put("Watchtower", "watchtower", x, y, yaw, folder="Watchtowers")
                world.take(x, y, 4)
                break
    return made, len(found)


def procedural(world, name, graph, x, y, folder="", points=(), closed=False, **settings):
    """An object that a graph fills: of `Content/nature`, along or inside a line of points."""
    size = settings.pop("size", (30.0, 30.0))
    parameters = ", ".join(f'"{key}": {n(value)}' for key, value in settings.pop("parameters", {}).items())
    height = world.terrain.at(x, y)
    rows = {
        "bevy_camera::visibility::Visibility": "Inherited",
        "bevy_ecs::name::Name": json.dumps(name),
        TRANSFORM: f"(translation: ({n(x)}, {n(y)}, {n(height)}), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0))",
        "oxide_runtime::procedural::ProceduralContent": f'(graph: "nature/{graph}.oxproc", seed: {settings.pop("seed", 0)}, size: ({n(size[0])}, {n(size[1])}), parameters: {{{parameters}}})',
    }
    if len(points):
        points = ", ".join(f"(position: ({n(a - x)}, {n(b - y)}, {n(world.terrain.at(a, b) - height)}), mode: Auto, tangent: (0.0, 0.0, 0.0), width: 1.0, roll: 0.0)" for a, b in points)
        rows["oxide_spline::Spline"] = f"(points: [{points}], closed: {'true' if closed else 'false'})"
    if folder:
        rows["oxide_runtime::folders::EditorFolder"] = f'(path: "{folder}")'
    # As the editor saves them: what they make is seen from everywhere.
    number = world.number()
    world.objects[number] = rows
    world.whole.add(number)
    return number


def with_fields(text):
    """The terrain of the Landscape template and one layer more: mown grass, where no tree grows
    by itself."""
    part = lambda after, name: re.search(r"        \(\n            name: \"" + name + r"\",\n.*?\n        \),\n", text[text.index(after):], re.S)[0]
    field = part("layers: [", "Meadow").replace('"Meadow"', '"Field"').replace("(1.15, 1.1, 0.9)", "(1.05, 1.1, 0.82)").replace("displacement: 0.08", "displacement: 0.05")
    grass = part("foliage: [", "Meadow Grass").replace('"Meadow Grass"', '"Field Grass"').replace('layer: "Meadow"', 'layer: "Field"')
    grass = re.sub(r"id: \d+", "id: 90", grass).replace("scale: (0.8, 1.25)", "scale: (0.45, 0.7)").replace("patch_gaps: true", "patch_gaps: false")
    assert field.count("Field") == 1 and grass.count("Field") == 2 and "id: 90" in grass
    return text.replace("    ],\n    foliage: [\n", field + "    ],\n    foliage: [\n" + grass, 1)


def orchards(world):
    """Trees in rows around the villages, each orchard with its fence."""
    rng, terrain = world.rng, world.terrain
    made = 0
    for name, cx, cy, reach, count in VILLAGES:
        wanted, tries = 1 + count // 7, 0
        while wanted and tries < 3000:
            tries += 1
            a, r = rng.uniform(0, math.tau), rng.uniform(0.6, 1.9) * reach
            x, y, yaw = cx + r * math.cos(a), cy + r * math.sin(a), rng.uniform(0, math.tau)
            long, wide = rng.uniform(17, 28), rng.uniform(13, 20)
            if not world.inside(x, y, 60) or terrain.tilt(x, y, 14) > (11 if tries < 1500 else 15):
                continue
            line = loop(x, y, long, wide, yaw, 0.03, rng.uniform(0, 6))
            spots = [(x + u * long * math.cos(yaw) - v * wide * math.sin(yaw), y + u * long * math.sin(yaw) + v * wide * math.cos(yaw)) for u in np.linspace(-0.85, 0.85, 7) for v in np.linspace(-0.85, 0.85, 5)]
            grows = lambda p: terrain.layer(ROCK, *p) + terrain.layer(SCREE, *p) < 0.2 and terrain.layer(PATH, *p) < 0.2
            if not all(grows(p) and world.free(*p, 2.2) for p in spots) or not all(grows(p) and world.free(*p, 0.8) for p in line):
                continue
            made += 1
            terrain.fell(spots, 12)
            # Mown as far as the fence, and a step beyond.
            rows, columns, u, v = terrain.around(x, y, max(long, wide) + 6)
            a, b = np.abs(u * math.cos(yaw) + v * math.sin(yaw)) / (long + 1.5), np.abs(-u * math.sin(yaw) + v * math.cos(yaw)) / (wide + 1.5)
            terrain.paint(rows, columns, FIELD, smooth((1 - (a ** 4 + b ** 4) ** 0.25) * 6 + 0.5))
            procedural(world, f"Orchard {made}", "orchard", x, y, f"Villages/{name}", line[:-1:4], True, seed=made, parameters={"Between rows": rng.choice([6.0, 6.5, 7.5])})
            for p in (*spots, *line):
                world.take(*p, 3.5)
            wanted -= 1
    return made


def avenues(world):
    """Tall trees where a road comes into the larger villages."""
    terrain = world.terrain
    made = 0
    for name, cx, cy, reach, count in VILLAGES:
        best = None
        for road in world.roads if count >= 8 else ():
            away = np.hypot(road.points[:, 0] - cx, road.points[:, 1] - cy)
            pieces = min(int(110 / Road.STEP), len(road.points) - 1)
            for k in range(0, len(road.points) - pieces, 8) if pieces * Road.STEP > 45 else ():
                part = slice(k, k + pieces)
                if not (0.6 * reach < away[part].min() < 1.6 * reach and away[part].max() < 2.6 * reach):
                    continue
                aside = float(np.median(road.width[part])) / 2 + 2.8
                sides = [road.beside(j, side, aside - road.width[j] / 2)[0] for j in range(k, k + pieces, 6) for side in (-1, 1)]
                good = sum(world.inside(*p, 20) and world.free(*p, 1.6) and terrain.layer(PATH, *p) < 0.4 and terrain.tilt(*p, 3) < 25 for p in sides) / len(sides) * (pieces * Road.STEP) ** 0.5
                good *= 1 - 0.7 * float(np.mean([terrain.layer(FOREST, *p) + terrain.layer(UNDERGROWTH, *p) for p in sides]))
                if best is None or good > best[0]:
                    best = (good, road.points[part][::8], aside, sides)
        if best:
            made += 1
            _, points, aside, sides = best
            terrain.fell(sides, 13)
            for p in sides:
                world.take(*p, 1.2)
            procedural(world, f"Avenue {made}", "avenue", *points[len(points) // 2], f"Villages/{name}", points, seed=made, parameters={"From the middle of the road": round(aside, 1)})
    return made


def lookout(world, folder, cx, cy, reach):
    """The place on a road, and the way to look, from which one sees most of a village."""
    houses = []
    for rows in world.objects.values():
        if json.loads(rows.get("bevy_ecs::name::Name", '""')).split(" ")[0] in ("House", "Chapel") and folder in rows.get("oxide_runtime::folders::EditorFolder", ""):
            houses.append([float(v) for v in re.search(r"translation: \(([^,]+), ([^,]+), ([^)]+)\)", rows[TRANSFORM]).groups()])
    houses = np.array(houses)
    best = None
    for road in world.roads:
        for k in range(4, len(road.points) - 4):
            here = road.points[k]
            if math.hypot(here[0] - cx, here[1] - cy) > reach + 30 or np.hypot(*(houses[:, :2] - here).T).min() < 9:
                continue
            eye = world.terrain.at(*here) + 1.7
            off = houses[:, :2] - here
            away = np.hypot(*off.T)
            level = (houses[:, 2] + 3 - eye) / away
            seen = (away > 16) & (away < 100) & (np.abs(level) < 0.2)
            for i in np.nonzero(seen)[0]:
                # No rise of the ground, and no other house, in between.
                between = [here + off[i] * t for t in (0.15, 0.3, 0.45, 0.6, 0.75)]
                seen[i] = all(world.terrain.at(*p) < eye + level[i] * away[i] * t - 0.5 for p, t in zip(between, (0.15, 0.3, 0.45, 0.6, 0.75)))
            for turn in np.linspace(0, math.tau, 49)[:-1]:
                angle = np.abs((np.arctan2(off[:, 1], off[:, 0]) - turn + math.pi) % math.tau - math.pi)
                worth = float((seen * (angle < 0.6) / (1 + away / 45)).sum())
                if best is None or worth > best[0]:
                    best = (worth, float(here[0]), float(here[1]), float(turn))
    return best[1:]


def root(world, seed):
    """What belongs to the whole level: from the Landscape template, with the player at the
    first houses."""
    before = set(world.objects)
    text = (LANDSCAPE / "levels/main.scn.ron").read_text(encoding="utf-8")
    blocks = re.findall(r"^    (\d+): \(\n      components: \{\n(.*?)^      \},\n    \),\n", text, re.S | re.M)
    numbers = {was: world.number() for was, _ in blocks}
    name, cx, cy, reach, _ = VILLAGES[0]
    x, y, yaw = lookout(world, f"Villages/{name}", cx, cy, reach)
    for was, block in blocks:
        rows = dict(re.findall(r'^        "([^"]+)": (.*?),\n(?=        "|\Z)', block, re.S | re.M))
        rows = {key: re.sub(r"\n\s*", " ", value) for key, value in rows.items()}
        # A child names its parent, and that is all that is written of a hierarchy.
        rows.pop("bevy_ecs::hierarchy::Children", None)
        if parent := rows.get("bevy_ecs::hierarchy::ChildOf"):
            rows["bevy_ecs::hierarchy::ChildOf"] = f"({numbers[parent.strip('()')]})"
        called = json.loads(rows.get("bevy_ecs::name::Name", '""'))
        if called == "Player":
            rows[TRANSFORM] = f"(translation: ({n(x)}, {n(y)}, {n(world.terrain.at(x, y) + 1.1)}), rotation: ({', '.join(repr(float(v)) for v in upright(yaw))}), scale: (1.0, 1.0, 1.0))"
        if called == "Camera":
            # At the eyes of the player: a camera looks along its -Z, with its Y up.
            eyes = quaternion([(math.sin(yaw), -math.cos(yaw), 0), (0, 0, 1), (-math.cos(yaw), -math.sin(yaw), 0)])
            rows[TRANSFORM] = f"(translation: ({n(x)}, {n(y)}, {n(world.terrain.at(x, y) + 1.7)}), rotation: ({', '.join(repr(float(v)) for v in eyes)}), scale: (1.0, 1.0, 1.0))"
        if called == "Sky":
            # The mist of the Landscape template lies where the villages are.
            sky = re.sub(r'weather: "[^"]*"', 'weather: "weather/clear_valley.oxweather"', rows["oxide_render::sky::Sky"])
            rows["oxide_render::sky::Sky"] = re.sub(r"time_of_day: [\d.]+", "time_of_day: 9.5", sky)
        if called == "Flyover Camera":
            # There is no mist here.
            rows["oxide_gameplay::camera_tour::CameraTour"] = rows["oxide_gameplay::camera_tour::CameraTour"].replace('"Sea of mist"', '"The gorge"')
        if called in ("Valley Flyover", "Valley View"):
            # The flight over the valley starts from wherever one is.
            rows["oxide_runtime::mosaic::AlwaysLoaded"] = "()"
        world.objects[numbers[was]] = rows
    number = world.number()
    world.objects[number] = {
        "bevy_camera::visibility::Visibility": "Inherited", "bevy_ecs::name::Name": '"Large World"',
        TRANSFORM: "(translation: (0.0, 0.0, 0.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0))",
        "oxide_runtime::mosaic::LargeWorld": f"(loading_range: 256.0, look_ahead: 1.5, cell_size: 64.0, tile_size: {n(TILE)})",
    }
    world.whole |= world.objects.keys() - before
    return x, y


def write_level(world, path):
    folder = path.with_name(path.name.removesuffix(".scn.ron") + ".tiles")
    folder.mkdir(parents=True, exist_ok=True)
    for old in folder.glob("*.oxtile"):
        old.unlink()
    files = {path: list(world.whole)}
    for number in world.objects.keys() - world.whole:
        x, y = re.search(r"translation: \(([^,]+), ([^,]+), ", world.objects[number][TRANSFORM]).groups()
        corner = [math.floor(float(v) / TILE) * TILE for v in (x, y)]
        files.setdefault(folder / f"x{corner[0]}_y{corner[1]}.oxtile", []).append(number)
    for file, numbers in files.items():
        with open(file, "w", encoding="utf-8", newline="\n") as out:
            out.write("(\n  resources: {},\n  entities: {\n")
            for number in sorted(numbers):
                out.write(f"    {number}: (\n      components: {{\n")
                for key, value in sorted(world.objects[number].items()):
                    out.write(f'        "{key}": {value},\n')
                out.write("      },\n    ),\n")
            out.write("  },\n)\n")
    return files


def registry(content):
    """The import settings of what is of this template; what it shares keeps its own."""
    lines = []
    for path in sorted(p for p in content.rglob("*") if p.is_file() and not p.name.startswith(".")):
        name = path.relative_to(content).as_posix()
        if name.endswith((".md", ".txt", ".oxtile", ".oxterraindata")):
            continue
        entry = dict(path=name, guid=str(uuid.uuid5(uuid.NAMESPACE_URL, f"oxide-large-world-sample/{name}")))
        if name.endswith(".gltf"):
            entry["gltf"] = dict(virtual_geometry=True, collision=dict(mode="file"))
        elif name.endswith(".jpg"):
            entry["texture"] = dict(role="normal" if name.endswith("_normal.jpg") else "color")
        lines.append(json.dumps(entry, separators=(",", ":")))
    (content / ".oxassets").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", type=Path, default=ROOT / "templates/large_world/Content")
    parser.add_argument("--seed", type=int, default=7)
    parser.add_argument("--no-models", action="store_true", help="the models are there already")
    parser.add_argument("--map", type=Path, help="draws where everything is")
    options = parser.parse_args()
    content = options.out
    models = valley_models.everything()
    if not options.no_models:
        valley_models.write_all(content / "village")
    terrain = Terrain(LANDSCAPE / "terrains/valley.oxterraindata")
    roads = find_roads(terrain)
    print(f"{len(roads)} roads, {sum(road.length for road in roads) / 1000:.1f} km")
    world = World(terrain, roads, options.seed, {name: model.bounds() for name, model in models.items()})
    for name, x, y, reach, count in VILLAGES:
        built = village(world, name, x, y, reach, count)
        if built < count:
            print(f"{name}: {built} houses and not {count}")
    print(ruins(world, 7), "ruins,", camps(world, 16), "camps, cabins and towers:", lonely(world, 14, 7))
    print(orchards(world), "orchards and", avenues(world), "avenues")
    along_roads(world)
    procedural(world, "Woods", "woods", 0.0, 0.0, seed=options.seed, size=(2 * HALF - 24, 2 * HALF - 24))
    start = root(world, options.seed)
    # What is on the ground is there before the last house changed it.
    (content / "terrains").mkdir(parents=True, exist_ok=True)
    terrain.write(content / "terrains/valley.oxterraindata")
    (content / "terrains/valley.oxterrain").write_text(with_fields((LANDSCAPE / "terrains/valley.oxterrain").read_text(encoding="utf-8")), encoding="utf-8", newline="\n")
    (content / "weather").mkdir(exist_ok=True)
    (content / "weather/clear_valley.oxweather").write_text(WEATHER, encoding="utf-8", newline="\n")
    files = write_level(world, content / "levels/main.scn.ron")
    registry(content)
    kinds = defaultdict(int)
    for rows in world.objects.values():
        kinds[re.sub(r" \d+$", "", json.loads(rows.get("bevy_ecs::name::Name", '"?"')))] += 1
    print(f"{len(world.objects)} objects in {len(files)} files, {sum(f.stat().st_size for f in files) / 1e6:.1f} MB; the player starts at {start}")
    print(", ".join(f"{count} {kind}" for kind, count in sorted(kinds.items(), key=lambda pair: -pair[1])[:40]))
    if options.map:
        draw(world, options.map)


def draw(world, path):
    from PIL import Image, ImageDraw

    terrain = world.terrain
    gy, gx = np.gradient(terrain.heights, SPACING)
    shade = np.clip(0.55 + 0.45 * ((-gx - gy) * 0.6 / np.sqrt(1 + gx * gx + gy * gy)), 0, 1)
    colors = np.array([[120, 170, 70], [190, 160, 110], [120, 120, 125], [40, 80, 30], [150, 150, 150], [170, 165, 150], [70, 115, 45], [255, 0, 255]], np.float32)
    rgb = np.tensordot(terrain.weights.astype(np.float32) / 255, colors, axes=(0, 0)) * shade[..., None]
    image = Image.fromarray(np.clip(rgb, 0, 255).astype(np.uint8))
    pen = ImageDraw.Draw(image)
    look = dict(House=((255, 60, 40), 4), Chapel=((255, 255, 255), 5), Barn=((255, 160, 40), 5), Fence=((90, 50, 20), 1), Stone=((200, 200, 210), 1), Lamp=((255, 255, 120), 1), Ruin=((190, 120, 255), 3), Tent=((60, 220, 255), 3), Cabin=((255, 110, 180), 4), Watchtower=((60, 90, 255), 6), Hay=((240, 220, 90), 2))
    for rows in world.objects.values():
        x, y = map(float, re.search(r"translation: \(([^,]+), ([^,]+), ", rows[TRANSFORM]).groups())
        color, size = look.get(json.loads(rows.get("bevy_ecs::name::Name", '"?"')).split()[0], ((20, 20, 20), 0))
        i, j = (x + HALF) / SPACING, (y + HALF) / SPACING
        pen.ellipse((i - size, j - size, i + size, j + size), fill=color)
    image.save(path)


if __name__ == "__main__":
    main()
