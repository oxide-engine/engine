"""Clip extra e glb ridotti per il manichino della Universal Animation Library.

Sorgente: Quaternius, "Universal Animation Library [Standard]" (CC0), file
`another engine-Godot/UAL1_Standard_RM.glb` (root motion sull'osso `root`).

Comandi (Python 3, solo libreria standard; i file scaricati non si toccano):

    python -I tools/animation/ual_clips.py extra  <UAL1_Standard_RM.glb> <out.glb>
        Scheletro senza mesh con le clip nostre: Wave, Turn_L90, Turn_R90.

    python -I tools/animation/ual_clips.py subset <UAL1_Standard_RM.glb> <out.glb> Clip1,Clip2,... [Extra1,Extra2]
        Manichino (mesh, pelle, materiali) con solo le clip elencate, più le
        clip extra indicate (tutte se manca l'elenco). Serve ai progetti
        piccoli (gameplay_demo, template).

Le clip nostre (CC0 come la sorgente):
- Wave: Idle_Loop con il braccio destro alzato che saluta (4 oscillazioni in 2,5 s).
  Pensata per il layer della parte superiore.
- Turn_L90 / Turn_R90: i passi di Walk_Loop sul posto (traslazione della radice
  tolta) mentre la radice ruota di ±90° intorno a Y con un'accelerazione morbida.
  Il root motion è tutto rotazione: serve a provare l'estrazione dello yaw.
"""

import json
import math
import struct
import sys

# --------------------------------------------------------------------------
# glb

def load_glb(path):
    data = open(path, "rb").read()
    magic, _version, _length = struct.unpack_from("<III", data, 0)
    assert magic == 0x46546C67, "not a GLB"
    clen, ctype = struct.unpack_from("<II", data, 12)
    assert ctype == 0x4E4F534A
    doc = json.loads(data[20:20 + clen])
    off = 20 + clen
    blen, btype = struct.unpack_from("<II", data, off)
    assert btype == 0x004E4942
    return doc, data[off + 8: off + 8 + blen]


COMPONENTS = {"SCALAR": 1, "VEC2": 2, "VEC3": 3, "VEC4": 4, "MAT4": 16}
FORMATS = {5126: "f", 5125: "I", 5123: "H", 5121: "B", 5122: "h", 5120: "b"}


def accessor_bytes(doc, blob, index):
    """I byte compatti di un accessor (stride rimosso)."""
    acc = doc["accessors"][index]
    view = doc["bufferViews"][acc["bufferView"]]
    fmt = FORMATS[acc["componentType"]]
    size = struct.calcsize(fmt) * COMPONENTS[acc["type"]]
    stride = view.get("byteStride", size)
    base = view.get("byteOffset", 0) + acc.get("byteOffset", 0)
    if stride == size:
        return blob[base: base + size * acc["count"]]
    return b"".join(blob[base + i * stride: base + i * stride + size] for i in range(acc["count"]))


def read_floats(doc, blob, index):
    acc = doc["accessors"][index]
    assert acc["componentType"] == 5126
    n = COMPONENTS[acc["type"]]
    raw = accessor_bytes(doc, blob, index)
    values = struct.unpack("<%df" % (len(raw) // 4), raw)
    return [tuple(values[i:i + n]) for i in range(0, len(values), n)]


class Builder:
    """Buffer binario nuovo: accessor copiati o scritti da valori."""

    def __init__(self):
        self.blob = bytearray()
        self.views = []
        self.accessors = []

    def _view(self, raw, target=None):
        while len(self.blob) % 4:
            self.blob.append(0)
        view = {"buffer": 0, "byteOffset": len(self.blob), "byteLength": len(raw)}
        if target:
            view["target"] = target
        self.blob.extend(raw)
        self.views.append(view)
        return len(self.views) - 1

    def copy(self, doc, blob, index, target=None):
        acc = dict(doc["accessors"][index])
        acc.pop("byteOffset", None)
        acc.pop("sparse", None)
        acc["bufferView"] = self._view(accessor_bytes(doc, blob, index), target)
        self.accessors.append(acc)
        return len(self.accessors) - 1

    def floats(self, rows, kind, with_bounds=False):
        n = COMPONENTS[kind]
        flat = [v for row in rows for v in row]
        raw = struct.pack("<%df" % len(flat), *flat)
        acc = {"bufferView": self._view(raw), "componentType": 5126, "count": len(rows), "type": kind}
        if with_bounds:
            acc["min"] = [min(r[i] for r in rows) for i in range(n)]
            acc["max"] = [max(r[i] for r in rows) for i in range(n)]
        self.accessors.append(acc)
        return len(self.accessors) - 1


def write_glb(path, doc, builder):
    doc["accessors"] = builder.accessors
    doc["bufferViews"] = builder.views
    doc["buffers"] = [{"byteLength": len(builder.blob)}]
    text = json.dumps(doc, separators=(",", ":")).encode()
    text += b" " * ((4 - len(text) % 4) % 4)
    blob = bytes(builder.blob) + b"\0" * ((4 - len(builder.blob) % 4) % 4)
    total = 12 + 8 + len(text) + 8 + len(blob)
    with open(path, "wb") as f:
        f.write(struct.pack("<III", 0x46546C67, 2, total))
        f.write(struct.pack("<II", len(text), 0x4E4F534A) + text)
        f.write(struct.pack("<II", len(blob), 0x004E4942) + blob)


# --------------------------------------------------------------------------
# quaternioni (x, y, z, w) e vettori

def qmul(a, b):
    ax, ay, az, aw = a
    bx, by, bz, bw = b
    return (aw * bx + ax * bw + ay * bz - az * by,
            aw * by - ax * bz + ay * bw + az * bx,
            aw * bz + ax * by - ay * bx + az * bw,
            aw * bw - ax * bx - ay * by - az * bz)


def qconj(q):
    return (-q[0], -q[1], -q[2], q[3])


def qnorm(q):
    n = math.sqrt(sum(c * c for c in q))
    return tuple(c / n for c in q)


def qrot(q, v):
    p = qmul(qmul(q, (v[0], v[1], v[2], 0.0)), qconj(q))
    return p[:3]


def qaxis(axis, angle):
    s = math.sin(angle / 2)
    return (axis[0] * s, axis[1] * s, axis[2] * s, math.cos(angle / 2))


def vnorm(v):
    n = math.sqrt(sum(c * c for c in v))
    return tuple(c / n for c in v)


def qarc(a, b):
    """La rotazione minima che porta la direzione a sulla direzione b."""
    a, b = vnorm(a), vnorm(b)
    d = sum(x * y for x, y in zip(a, b))
    if d < -0.999999:
        return (1.0, 0.0, 0.0, 0.0)
    c = (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])
    return qnorm((c[0], c[1], c[2], 1.0 + d))


def smoothstep(x):
    x = min(max(x, 0.0), 1.0)
    return x * x * (3 - 2 * x)


# --------------------------------------------------------------------------
# clip

class Clip:
    """Una clip campionata: tempi e, per nodo, (traslazioni, rotazioni, scale)."""

    def __init__(self, name, times, tracks):
        self.name = name
        self.times = times
        self.tracks = tracks  # nodo -> {"translation": [...], "rotation": [...], "scale": [...]}


def read_clip(doc, blob, name):
    anim = next(a for a in doc["animations"] if a["name"] == name)
    times = None
    tracks = {}
    for ch in anim["channels"]:
        sampler = anim["samplers"][ch["sampler"]]
        t = [row[0] for row in read_floats(doc, blob, sampler["input"])]
        if times is None:
            times = t
        assert t == times, "la clip deve avere un solo insieme di tempi"
        tracks.setdefault(ch["target"]["node"], {})[ch["target"]["path"]] = read_floats(doc, blob, sampler["output"])
    return Clip(name, times, tracks)


def node_index(doc, name):
    return next(i for i, n in enumerate(doc["nodes"]) if n.get("name") == name)


def parents(doc):
    out = {}
    for i, n in enumerate(doc["nodes"]):
        for c in n.get("children", []):
            out[c] = i
    return out


def local_at(doc, clip, node, frame):
    """(traslazione, rotazione) locali del nodo al fotogramma, dalla clip o dal riposo."""
    n = doc["nodes"][node]
    track = clip.tracks.get(node, {})
    t = track["translation"][frame] if "translation" in track else tuple(n.get("translation", (0, 0, 0)))
    r = track["rotation"][frame] if "rotation" in track else tuple(n.get("rotation", (0, 0, 0, 1)))
    return t, r


def global_rotation(doc, parent_of, clip, node, frame):
    chain = []
    while node is not None:
        chain.append(node)
        node = parent_of.get(node)
    q = (0.0, 0.0, 0.0, 1.0)
    for n in reversed(chain):
        q = qmul(q, local_at(doc, clip, n, frame)[1])
    return q


def make_wave(doc, blob):
    """Idle_Loop con il braccio destro che saluta."""
    idle = read_clip(doc, blob, "Idle_Loop")
    parent_of = parents(doc)
    clav, up, low, hand = (node_index(doc, n) for n in ("clavicle_r", "upperarm_r", "lowerarm_r", "hand_r"))
    tracks = {n: {k: list(v) for k, v in tr.items()} for n, tr in idle.tracks.items()}
    duration = idle.times[-1]
    waves = 4
    for f, time in enumerate(idle.times):
        # Il personaggio guarda +Z, la sua destra è -X.
        blend_in = 1.0  # sempre alzato: il layer sfuma il peso
        phase = math.sin(2 * math.pi * waves * time / duration)
        upper_dir = vnorm((-0.55, 0.80, 0.18))
        fore_dir = vnorm((-0.12 + 0.38 * phase, 1.0, 0.22))
        g_parent = global_rotation(doc, parent_of, idle, clav, f)
        # Braccio: dalla posa dell'idle, la rotazione minima che porta l'osso
        # (direzione verso il giunto figlio) dove serve.
        _, r_up = local_at(doc, idle, up, f)
        g_up_idle = qmul(g_parent, r_up)
        child_t, _ = local_at(doc, idle, low, f)
        g_up = qmul(qarc(qrot(g_up_idle, child_t), upper_dir), g_up_idle)
        g_up = qnorm(g_up)
        tracks[up]["rotation"][f] = qnorm(qmul(qconj(g_parent), g_up))
        _, r_low = local_at(doc, idle, low, f)
        g_low_idle = qmul(g_up, r_low)
        child_t, _ = local_at(doc, idle, hand, f)
        g_low = qnorm(qmul(qarc(qrot(g_low_idle, child_t), fore_dir), g_low_idle))
        tracks[low]["rotation"][f] = qnorm(qmul(qconj(g_up), g_low))
        # Mano allineata all'avambraccio, leggermente piegata indietro.
        tracks[hand]["rotation"][f] = qaxis((1.0, 0.0, 0.0), math.radians(-12.0 * blend_in))
    return Clip("Wave", list(idle.times), tracks)


def make_turn(doc, blob, degrees, name):
    """Walk_Loop sul posto con la radice che ruota di `degrees` intorno a Y."""
    walk = read_clip(doc, blob, "Walk_Loop")
    root = node_index(doc, "root")
    rest_r = tuple(doc["nodes"][root].get("rotation", (0, 0, 0, 1)))
    tracks = {n: {k: list(v) for k, v in tr.items()} for n, tr in walk.tracks.items()}
    duration = walk.times[-1]
    for f, time in enumerate(walk.times):
        yaw = math.radians(degrees) * smoothstep(time / duration)
        tracks[root]["translation"][f] = (0.0, 0.0, 0.0)
        anim_r = walk.tracks[root]["rotation"][f] if "rotation" in walk.tracks[root] else rest_r
        tracks[root]["rotation"][f] = qnorm(qmul(qaxis((0.0, 1.0, 0.0), yaw), anim_r))
    return Clip(name, list(walk.times), tracks)


def write_clip(builder, clip):
    """L'animazione glTF di una clip (indici dei nodi già rimappati)."""
    times = builder.floats([(t,) for t in clip.times], "SCALAR", with_bounds=True)
    samplers, channels = [], []
    for node in sorted(clip.tracks):
        for path in ("translation", "rotation", "scale"):
            values = clip.tracks[node].get(path)
            if values is None:
                continue
            out = builder.floats(values, "VEC4" if path == "rotation" else "VEC3")
            samplers.append({"input": times, "interpolation": "LINEAR", "output": out})
            channels.append({"sampler": len(samplers) - 1, "target": {"node": node, "path": path}})
    return {"name": clip.name, "samplers": samplers, "channels": channels}


def remap_clip(clip, mapping):
    return Clip(clip.name, clip.times, {mapping[n]: tr for n, tr in clip.tracks.items() if n in mapping})


def extra_clips(doc, blob):
    return [make_wave(doc, blob), make_turn(doc, blob, 90.0, "Turn_L90"), make_turn(doc, blob, -90.0, "Turn_R90")]


def cmd_extra(src, dst):
    doc, blob = load_glb(src)
    armature = node_index(doc, "Armature")
    # Solo l'albero delle ossa: niente mesh, niente pelle.
    keep = []

    def visit(i):
        if "mesh" in doc["nodes"][i]:
            return
        keep.append(i)
        for c in doc["nodes"][i].get("children", []):
            visit(c)

    visit(armature)
    mapping = {old: new for new, old in enumerate(keep)}
    nodes = []
    for old in keep:
        n = {k: v for k, v in doc["nodes"][old].items() if k not in ("mesh", "skin")}
        if "children" in n:
            n["children"] = [mapping[c] for c in n["children"] if c in mapping]
            if not n["children"]:
                del n["children"]
        nodes.append(n)
    builder = Builder()
    out = {
        "asset": {"version": "2.0", "generator": "OxideEngine tools/animation/ual_clips.py",
                  "copyright": "CC0 1.0: Quaternius (Universal Animation Library) and OxideEngine"},
        "scene": 0,
        "scenes": [{"name": "Scene", "nodes": [mapping[armature]]}],
        "nodes": nodes,
    }
    out["animations"] = [write_clip(builder, remap_clip(c, mapping)) for c in extra_clips(doc, blob)]
    write_glb(dst, out, builder)


def cmd_subset(src, dst, names, extras=None):
    doc, blob = load_glb(src)
    builder = Builder()
    out = {k: v for k, v in doc.items() if k not in ("accessors", "bufferViews", "buffers", "animations")}
    out["asset"] = dict(doc["asset"], generator="OxideEngine tools/animation/ual_clips.py (subset)",
                        copyright="CC0 1.0: Quaternius (Universal Animation Library) and OxideEngine")
    meshes = []
    for mesh in doc["meshes"]:
        prims = []
        for p in mesh["primitives"]:
            q = dict(p)
            q["attributes"] = {k: builder.copy(doc, blob, v, 34962) for k, v in p["attributes"].items()}
            if "indices" in p:
                q["indices"] = builder.copy(doc, blob, p["indices"], 34963)
            prims.append(q)
        meshes.append(dict(mesh, primitives=prims))
    out["meshes"] = meshes
    out["skins"] = [dict(s, inverseBindMatrices=builder.copy(doc, blob, s["inverseBindMatrices"])) for s in doc["skins"]]
    animations = []
    for name in names:
        animations.append(write_clip(builder, read_clip(doc, blob, name)))
    identity = {i: i for i in range(len(doc["nodes"]))}
    for clip in extra_clips(doc, blob):
        if extras is None or clip.name in extras:
            animations.append(write_clip(builder, remap_clip(clip, identity)))
    out["animations"] = animations
    write_glb(dst, out, builder)


if __name__ == "__main__":
    command = sys.argv[1]
    if command == "extra":
        cmd_extra(sys.argv[2], sys.argv[3])
    elif command == "subset":
        cmd_subset(sys.argv[2], sys.argv[3], sys.argv[4].split(","), sys.argv[5].split(",") if len(sys.argv) > 5 else None)
    else:
        raise SystemExit("comando sconosciuto: " + command)
