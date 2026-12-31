"""Chooses the best take of each generated clip, and writes chosen.json.

usage: python judge.py <folder of generated clips, named <clip>__<seed>.glb>

A take is better when it turns by what its name says, its feet slide less and no bone jumps.
Needs numpy.
"""
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np

from make_clips import read_glb

FPS = 30


def matrices(q):
    x, y, z, w = q.T
    return np.stack([1 - 2 * (y * y + z * z), 2 * (x * y - z * w), 2 * (x * z + y * w), 2 * (x * y + z * w), 1 - 2 * (x * x + z * z), 2 * (y * z - x * w), 2 * (x * z - y * w), 2 * (y * z + x * w), 1 - 2 * (x * x + y * y)], -1).reshape(-1, 3, 3)


def in_the_world(nodes, tracks):
    """Rotation and place of each node at each frame, by name."""
    parents = {child: i for i, node in enumerate(nodes) for child in node.get("children", [])}
    frames = max(len(values) for _, values in tracks.values())
    done = {}

    def track(node, key, rest):
        values = tracks[(node, key)][1] if (node, key) in tracks else np.asarray([rest], "f4")
        return np.broadcast_to(values if len(values) == frames else values[:1], (frames, len(rest)))

    def place(node):
        if node not in done:
            turn = matrices(track(node, "rotation", nodes[node].get("rotation", [0, 0, 0, 1])))
            at = track(node, "translation", nodes[node].get("translation", [0, 0, 0]))
            if node in parents:
                above_turn, above_at = place(parents[node])
                turn, at = above_turn @ turn, above_at + np.einsum("nij,nj->ni", above_turn, at)
            done[node] = (turn, at)
        return done[node]

    return {node["name"]: place(i) for i, node in enumerate(nodes)}


def measure(path):
    nodes, tracks = read_glb(path)
    world = in_the_world(nodes, tracks)
    left = world["Hips"][0][:, :, 0]
    heading = np.unwrap(np.arctan2(-left[:, 2], left[:, 0]))
    heading = np.convolve(np.pad(heading, 8, "edge"), np.ones(17) / 17, "valid")
    speed = lambda joint: np.linalg.norm(np.diff(world[joint][1][:, [0, 2]], axis=0), axis=1) * FPS
    # The foot that carries is the lower of the two, unless both are in the air.
    feet = ["LeftToeBase", "RightToeBase"]
    height = np.stack([world[foot][1][1:, 1] for foot in feet])
    slide = np.where(height[0] < height[1], speed(feet[0]), speed(feet[1]))[height.min(0) < np.percentile(height.min(0), 5) + 0.02]
    jump = 0.0
    for (_, key), (_, q) in tracks.items():
        if key == "rotation" and len(q) > 2:
            step = np.degrees(2 * np.arccos(np.clip(np.abs((q[1:] * q[:-1]).sum(1)), 0, 1)))
            jump = max(jump, float(np.abs(np.diff(step)).max()))
    return {"seconds": len(heading) / FPS, "slide": float(slide.mean() * 100), "slide90": float(np.percentile(slide, 90) * 100), "speed": float(np.median(speed("Hips"))), "turn": float(-np.degrees(heading[-1] - heading[0])), "jump": jump}


def wanted_turn(name):
    side = -1 if "left" in name else 1
    if "circle" in name:
        return side * 360
    if "back" in name or name in ("crouch_left", "crouch_right"):
        return side * 180
    angle = re.search(r"_(\d+)", name)
    return side * int(angle.group(1)) if angle else 0


def main():
    takes = defaultdict(list)
    for path in sorted(Path(sys.argv[1]).glob("*__*.glb")):
        name = path.stem.split("__")[0]
        row = measure(path)
        row["off"] = abs(row["turn"] - wanted_turn(name))
        row["cost"] = row["slide"] + row["slide90"] / 4 + row["off"] / 4 + max(row["jump"] - 20, 0) / 2
        takes[name].append((row["cost"], path.stem, row))
    chosen = {}
    for name, rows in takes.items():
        rows.sort(key=lambda row: row[0])
        _, chosen[name], row = rows[0]
        print(f"{chosen[name]:26} " + " ".join(f"{key} {value:.1f}" for key, value in row.items()) + "   others " + " ".join(f"{cost:.0f}" for cost, *_ in rows[1:]))
    (Path(__file__).parent / "chosen.json").write_text(json.dumps(chosen, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
