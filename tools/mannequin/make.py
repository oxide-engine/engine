"""Makes the Mannequin again: `python tools/mannequin/make.py [--blender <blender.exe>]` (needs numpy; about three minutes).

1. `body.py`   a neutral body from the public domain shapes of MakeHuman (downloaded the first time)
2. `pose.py`   the body brought onto the joints of the engine's skeleton
3. `parts.py`  shells, joints and undersuit, carved around the body as distance fields
4. `final.py`  light meshes with the normals of the dense ones, hidden faces removed, weights
5. `graft.py`  the mesh in the model of the template: skeleton, rest pose and clips stay byte by byte

The result goes in the templates and in the Gameplay Demo; then
`OXIDE_BLESS=1 cargo test -p oxide_import --test mannequin` writes the one inside the executable.
To look at a pose: `blender -b <work>/mannequin.blend -P render.py -- <out> Walk:0.3:40` (clip, moment, angle).
"""
import argparse, os, shutil, subprocess, sys, tempfile, urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).parent
ROOT = HERE.parent.parent
MODELS = [ROOT / p / "Content/characters/mannequin/Mannequin.glb" for p in ("templates/third_person", "templates/coop", "games/gameplay_demo")]
MAKEHUMAN = "https://raw.githubusercontent.com/makehumancommunity/makehuman/master/makehuman/data/"
FILES = ["3dobjs/base.obj", "rigs/default.mhskel", "rigs/default_weights.mhw"]
FILES += [f"targets/macrodetails/{r}-{g}-young.target" for r in ("african", "asian", "caucasian") for g in ("male", "female")]
FILES += [f"targets/macrodetails/universal-{g}-young-maxmuscle-averageweight.target" for g in ("male", "female")]
GROUPS = [["head", "ears", "chest"], ["pelvis", "joints", "upperarm"], ["shoulder", "forearm", "thigh", "shin"], ["foot", "kneecap"], ["suit"], ["hand"]]

args = argparse.ArgumentParser()
args.add_argument("--blender", default=r"C:\Program Files\Blender Foundation\Blender 5.1\blender.exe")
args = args.parse_args()
work = Path(os.environ.setdefault("MANNEQUIN_WORK", str(Path(tempfile.gettempdir()) / "oxide-mannequin")))
(work / "mh").mkdir(parents=True, exist_ok=True)


def blender(script, *rest):
    subprocess.run([args.blender, "-b", "--factory-startup", "--python-exit-code", "1", "-P", str(HERE / script), "--", *rest], check=True, stdout=subprocess.DEVNULL)


def fetch(name):
    target = work / "mh" / name.rsplit("/", 1)[1].replace("default_weights", "weights")
    if not target.exists():
        target.write_bytes(urllib.request.urlopen(MAKEHUMAN + name).read())


with ThreadPoolExecutor(4) as pool:
    list(pool.map(fetch, FILES))
shutil.copyfile(MODELS[0], work / "before.glb")
blender("body.py")
subprocess.run([sys.executable, str(HERE / "pose.py")], check=True)
with ThreadPoolExecutor(3) as pool:
    list(pool.map(lambda group: blender("parts.py", *group), GROUPS))
blender("final.py")
subprocess.run([sys.executable, str(HERE / "graft.py"), str(work / "before.glb"), str(work / "mesh.glb"), str(work / "Mannequin.glb")], check=True)
for model in MODELS:
    shutil.copyfile(work / "Mannequin.glb", model)
    print("written", model)
