"""Makes the two files of movement of the Motion Matching template.

usage: python make_clips.py <folder of generated clips> <100STYLE folder> <template folder>

- `Content/movement/player.glb`: the clips of the player, made from text by the add-on Text to
  Animation (docs/text-to-animation.md). `chosen.json` says which take of each: they were generated three
  times and judged by judge.py.
- `Content/movement/styles.glb`: parts of the recordings of The 100STYLE Dataset (Ian Mason,
  Sebastian Starke, Taku Komura; CC BY 4.0, zenodo.org/records/8127870), from BVH at 60 frames a
  second to 30.

One file has one skeleton and all its animations. Axes and units of glTF: the import of the
engine converts them. Needs numpy.
"""
import csv
import json
import struct
import sys
from pathlib import Path

import numpy as np

HERE = Path(__file__).parent
# The style, the recording (FW: walking around, ID: standing), and the seconds to take.
STYLES = json.loads((HERE / "styles.json").read_text(encoding="utf-8"))


def read_glb(path):
    data = path.read_bytes()
    length = struct.unpack("<I", data[12:16])[0]
    doc, rest = json.loads(data[20:20 + length]), data[28 + length:]

    def values(index):
        accessor = doc["accessors"][index]
        view = doc["bufferViews"][accessor["bufferView"]]
        start = view.get("byteOffset", 0) + accessor.get("byteOffset", 0)
        width = {"SCALAR": 1, "VEC3": 3, "VEC4": 4}[accessor["type"]]
        return np.frombuffer(rest, "<f4", accessor["count"] * width, start).reshape(-1, width)

    animation = doc["animations"][0]
    tracks = {}
    for channel in animation["channels"]:
        sampler = animation["samplers"][channel["sampler"]]
        tracks[(channel["target"]["node"], channel["target"]["path"])] = (values(sampler["input"])[:, 0], values(sampler["output"]))
    return doc["nodes"], tracks


def read_bvh(path, first, last):
    """The joints as nodes, and the tracks at 30 frames a second, in metres."""
    text = path.read_text().split("MOTION")
    nodes, channels, stack, last_joint = [], [], [], None
    for line in text[0].splitlines():
        words = line.split()
        if not words:
            continue
        if words[0] in ("ROOT", "JOINT"):
            nodes.append({"name": words[1], "children": []})
            channels.append([])
            last_joint = len(nodes) - 1
            if stack and stack[-1] is not None:
                nodes[stack[-1]]["children"].append(last_joint)
        elif words[0] == "End":
            last_joint = None
        elif words[0] == "{":
            stack.append(last_joint)
        elif words[0] == "}":
            stack.pop()
        elif words[0] == "OFFSET" and stack[-1] is not None:
            nodes[stack[-1]]["translation"] = [float(v) * 0.01 for v in words[1:]]
        elif words[0] == "CHANNELS":
            channels[stack[-1]] = words[2:]
    # At rest it stands on the ground.
    parents = {child: i for i, node in enumerate(nodes) for child in node["children"]}

    def height(joint):
        return nodes[joint]["translation"][1] + (height(parents[joint]) if joint in parents else 0.0)

    lowest = min(height(i) for i in range(len(nodes)))
    nodes[0]["translation"] = [0.0, nodes[0]["translation"][1] - lowest, 0.0]
    rows = np.array([[float(v) for v in row.split()] for row in text[1].strip().splitlines()[2:][first:last:2]])
    times = np.arange(len(rows), dtype="<f4") / 30
    tracks, column = {}, 0
    for joint, names in enumerate(channels):
        turn = np.tile([0.0, 0.0, 0.0, 1.0], (len(rows), 1))
        place = np.zeros((len(rows), 3))
        for name in names:
            value, column = rows[:, column], column + 1
            axis = "XYZ".index(name[0])
            if name.endswith("position"):
                place[:, axis] = value * 0.01
            else:
                one = np.zeros((len(rows), 4))
                one[:, axis], one[:, 3] = np.sin(np.radians(value) / 2), np.cos(np.radians(value) / 2)
                turn = multiply(turn, one)
        tracks[(joint, "rotation")] = (times, turn.astype("<f4"))
        if joint == 0:
            place -= [place[0, 0], 0.0, place[0, 2]]
            tracks[(joint, "translation")] = (times, place.astype("<f4"))
    return nodes, tracks


def multiply(a, b):
    ax, ay, az, aw = a.T
    bx, by, bz, bw = b.T
    return np.stack([aw * bx + ax * bw + ay * bz - az * by, aw * by - ax * bz + ay * bw + az * bx, aw * bz + ax * by - ay * bx + az * bw, aw * bw - ax * bx - ay * by - az * bz], 1)


def write(path, clips, copyright):
    """`clips`: the name, the nodes and the tracks of each. The nodes are the same for all."""
    names = [node.get("name") for node in clips[0][1]]
    doc = {"asset": {"version": "2.0", "generator": "tools/motion_matching/make_clips.py", "copyright": copyright}, "scene": 0, "accessors": [], "bufferViews": [], "animations": []}
    doc["nodes"] = [{key: value for key, value in node.items() if value not in ([], None)} for node in clips[0][1]]
    below = {child for node in doc["nodes"] for child in node.get("children", [])}
    doc["scenes"] = [{"nodes": [i for i in range(len(names)) if i not in below]}]
    data = bytearray()

    def accessor(values, kind):
        doc["bufferViews"].append({"buffer": 0, "byteOffset": len(data), "byteLength": values.nbytes})
        data.extend(values.astype("<f4").tobytes())
        row = {"bufferView": len(doc["bufferViews"]) - 1, "componentType": 5126, "count": len(values), "type": kind}
        if kind == "SCALAR":
            row |= {"min": [float(values.min())], "max": [float(values.max())]}
        doc["accessors"].append(row)
        return len(doc["accessors"]) - 1

    for name, nodes, tracks in clips:
        assert [node.get("name") for node in nodes] == names, name
        samplers, channels, times_of = [], [], {}
        for (node, target), (times, values) in sorted(tracks.items()):
            if np.abs(values - values[0]).max() < 1e-5 and target == "rotation" and np.abs(np.abs(values[0]) - [0, 0, 0, 1]).max() < 1e-5:
                continue
            key = times.tobytes()
            if key not in times_of:
                times_of[key] = accessor(times, "SCALAR")
            samplers.append({"input": times_of[key], "output": accessor(values, "VEC4" if target == "rotation" else "VEC3")})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": target}})
        doc["animations"].append({"name": name, "samplers": samplers, "channels": channels})
    doc["buffers"] = [{"byteLength": len(data)}]
    text = json.dumps(doc, separators=(",", ":")).encode()
    text += b" " * (-len(text) % 4)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(struct.pack("<4sII", b"glTF", 2, 28 + len(text) + len(data)) + struct.pack("<I4s", len(text), b"JSON") + text + struct.pack("<I4s", len(data), b"BIN\0") + bytes(data))
    print(f"{path}: {len(clips)} clips, {sum(max(t[-1] for t, _ in tracks.values()) for *_, tracks in clips):.0f} s, {path.stat().st_size / 1e6:.1f} MB")


def main():
    generated, styles, template = map(Path, sys.argv[1:])
    movement = template / "Content" / "movement"
    chosen = json.loads((HERE / "chosen.json").read_text(encoding="utf-8"))
    write(movement / "player.glb", [(name, *read_glb(generated / f"{take}.glb")) for name, take in chosen.items()], "Made with Text to Animation (NVIDIA Kimodo)")
    cuts = {row["STYLE_NAME"]: row for row in csv.DictReader((styles / "Frame_Cuts.csv").open())}
    clips = []
    for name, style, recording, start, end in STYLES:
        first = int(cuts[style][f"{recording}_START"])
        last = int(cuts[style][f"{recording}_STOP"])
        begin, stop = first + round(start * 60), min(last, first + round(end * 60))
        clips.append((name, *read_bvh(styles / style / f"{style}_{recording}.bvh", begin, stop)))
    write(movement / "styles.glb", clips, "The 100STYLE Dataset, Ian Mason, Sebastian Starke, Taku Komura, CC BY 4.0. Cut, and brought to 30 frames a second")


if __name__ == "__main__":
    main()
