"""Ground layers of the forest pack -> albedo .jpg, OpenGL normal .png, packed
surface .png (R occlusion, G roughness, B 0) and height .png, as the terrain
layers of the Landscape template read them. python ground.py <pack zip> <out folder> [name ...]"""
import sys, io, os, zipfile, numpy as np
from PIL import Image
LAYERS = {
    # Stones on bare earth: the debris under the cliffs.
    "scree": dict(albedo="terrain/materials/snow/mix_stone_on_earth_ground_Base_Color.jpg", normal="terrain/materials/snow/mix_stone_on_earth_ground_Normal.jpg",
                  height="terrain/materials/snow/mix_stone_on_earth_ground_Height.jpg"),
    # Beds of limestone: the bands of a cliff. Its roughness map is in another scale than
    # the others (0.19 on dry stone, 0.06 on wet): read as it is, a cliff shines like a waterfall.
    "strata": dict(albedo="terrain/materials/rock/limestone_bed_Base_Color.jpg", normal="terrain/materials/rock/limestone_bed_Normal.jpg",
                   height="terrain/materials/rock/limestone_bed_Height.jpg", occlusion="terrain/materials/rock/limestone_bed_Ambient_Occlusion.jpg"),
}
SIZE = 1024
def load(z, path, mode):
    im = Image.open(io.BytesIO(z.read(path)))
    if mode == "L" and im.mode.startswith("I"):
        a = np.array(im, np.float32); a = (a - a.min()) / max(a.max() - a.min(), 1e-6) * 255; im = Image.fromarray(a.astype(np.uint8))
    return im.convert(mode).resize((SIZE, SIZE), Image.LANCZOS)
def convert(z, out, name):
    f = LAYERS[name]; albedo = load(z, f["albedo"], "RGB"); normal = load(z, f["normal"], "RGB"); height = load(z, f["height"], "L")
    # The green of the normal map points to the top of the picture (OpenGL): where the
    # height says otherwise the map is DirectX and its green is turned.
    n = np.array(normal, np.float32) / 127.5 - 1; h = np.array(height, np.float32) / 255
    if np.corrcoef(n[..., 1].ravel(), (np.roll(h, -1, 0) - np.roll(h, 1, 0)).ravel())[0, 1] < 0:
        a = np.array(normal); a[..., 1] = 255 - a[..., 1]; normal = Image.fromarray(a)
    # Without occlusion or roughness in the pack: the hollows of the height are a
    # little occluded, and dry stones are matt.
    ao = np.asarray(load(z, f["occlusion"], "L")) if "occlusion" in f else np.clip(150 + h * 150, 0, 255).astype(np.uint8)
    rough = np.asarray(load(z, f["roughness"], "L")) if "roughness" in f else np.full_like(ao, 232)
    surface = Image.merge("RGB", (Image.fromarray(ao), Image.fromarray(rough), Image.new("L", (SIZE, SIZE), 0)))
    albedo.save(os.path.join(out, name + ".jpg"), quality=90, subsampling=0); normal.save(os.path.join(out, name + "_normal.png"), optimize=True)
    surface.save(os.path.join(out, name + "_surface.png"), optimize=True); height.save(os.path.join(out, name + "_height.png"), optimize=True)
    print(name, sum(os.path.getsize(os.path.join(out, name + s)) for s in (".jpg", "_normal.png", "_surface.png", "_height.png")) // 1000, "KB", "mean albedo", np.round(np.asarray(albedo).reshape(-1, 3).mean(0) / 255, 2))
if __name__ == "__main__":
    with zipfile.ZipFile(sys.argv[1]) as z:
        for name in sys.argv[3:] or LAYERS: convert(z, sys.argv[2], name)
