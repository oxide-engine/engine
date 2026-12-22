"""The valley of the Landscape template: a square of the pack's terrain, with its
rock, its roads and its woods.
python valley.py <pack folder> <work folder>
writes heights.f32 and weights.u8 in the work folder; then
cargo run -p oxide_terrain --example from_rasters -- <file.oxterrain> heights.f32 weights.u8

The layers of the .oxterrain must be, in this order: Meadow, Path, Rock, Forest Floor,
Scree, Strata, Undergrowth. Needs OpenCV (the heights are an EXR)."""
import os, sys
os.environ["OPENCV_IO_ENABLE_OPENEXR"] = "1"; os.environ["OPENCV_IO_MAX_IMAGE_PIXELS"] = str(2 ** 34)
import cv2, numpy as np
MAP_METRES = 5000.0            # what the maps cover
SIDE, SPACING = 2049, 2.0      # 32 x 32 chunks, a sample every two metres
FLOOR = 300.0                  # metres taken away: the bottom of the valley is about 0

def smooth(a, b, x): t = np.clip((x - a) / (b - a), 0, 1); return t * t * (3 - 2 * t)
def noise(size, seed):
    """Smooth noise in 0..1, a bump every `size` metres and finer ones on it."""
    rng = np.random.default_rng(seed); out = np.zeros((SIDE, SIDE), np.float32)
    for k, w in ((1, 0.6), (2.7, 0.28), (7.1, 0.12)):
        n = int(SIDE * SPACING / size * k) + 3; out += w * cv2.resize(rng.random((n, n)).astype(np.float32), (SIDE, SIDE), interpolation=cv2.INTER_CUBIC)
    return np.clip(out, 0, 1)

def main(pack, work):
    maps = os.path.join(pack, "terrain", "maps", "T_ForestAppTerrain_A1_")
    read = lambda name: cv2.imread(maps + name, cv2.IMREAD_UNCHANGED)
    # Where each sample falls on the maps, in their pixels.
    metres = (np.arange(SIDE) - (SIDE - 1) / 2) * SPACING
    def crop(im):
        n = im.shape[0]; at = ((metres / MAP_METRES + 0.5) * n - 0.5).astype(np.float32); step = SPACING / (MAP_METRES / n)
        im = cv2.GaussianBlur(im.astype(np.float32), (0, 0), step * 0.4); return cv2.remap(im, *np.meshgrid(at, at), cv2.INTER_CUBIC)
    height = crop(read("HeightRaw.exr")) - FLOOR
    full = 65535.0
    # The masks are BGR: roads in the red, cliffs in the green, where water ran in the blue.
    mask = np.clip(crop(read("RgbMask02.png")) / full, 0, 1); road, cliff, water = mask[..., 2], mask[..., 1], mask[..., 0]
    trees = np.clip(crop(read("DensityLargeBlur.png")) / full, 0, 1); bushes = np.clip(crop(read("DensityMediumBlur.png")) / full, 0, 1)
    gy, gx = np.gradient(height, SPACING); steep = np.degrees(np.arctan(np.hypot(gx, gy)))
    # Rock: the cliffs of the map and whatever is too steep for soil, with a ragged edge.
    ragged = (noise(24, 1) - 0.5) * 16
    rock = np.maximum(smooth(0.15, 0.5, cliff), smooth(46, 56, steep + ragged))
    # On flat ground, along the river above all, it lies under gravel.
    flat = rock * (1 - smooth(14, 24, steep)); rock = rock - flat
    # Limestone, with the plain rock showing in patches along its beds.
    band = np.sin(height * 0.10 + noise(160, 3) * 9) * 0.5 + 0.5; strata = rock * (1 - 0.8 * smooth(0.62, 0.85, band * 0.5 + noise(45, 4) * 0.5))
    # Debris in tongues under the cliffs and along the gullies.
    near = cv2.GaussianBlur(rock, (0, 0), 9); scree = np.clip(smooth(0.12, 0.4, near) * smooth(27, 36, steep) * smooth(0.35, 0.6, noise(38, 5)) + smooth(0.45, 0.9, water) * smooth(20, 30, steep) * 0.7, 0, 1)
    path = np.maximum(smooth(0.12, 0.5, road), flat)
    # Woods. The maps say where the pack's own scatter is thickest; a slope left to
    # itself is wooded all over, so young trees cover whatever is not a flat meadow,
    # and tall ones gather in stands, more of them the higher it goes.
    slope = smooth(11, 19, steep + (noise(60, 7) - 0.5) * 14); stands = noise(130, 8)
    tall = np.maximum(smooth(0.1, 0.45, trees), slope * smooth(0.6, 0.72, stands + 0.16 * smooth(60, 380, height)))
    young = np.maximum(smooth(0.1, 0.5, bushes) * smooth(4, 10, steep + (noise(45, 9) - 0.5) * 14), slope)
    layers = {1: path}; left = 1 - path
    def take(amount): nonlocal left; got = left * np.clip(amount, 0, 1); left = left - got; return got
    r = take(rock); share = np.divide(strata, np.maximum(rock, 1e-6)); layers[2] = r * (1 - share); layers[5] = r * share
    layers[4] = take(scree); layers[3] = take(tall); layers[6] = take(young)
    weights = np.zeros((SIDE, SIDE, 8), np.uint8)
    for k, w in layers.items(): weights[..., k] = np.floor(w * 255)
    os.makedirs(work, exist_ok=True)
    height.astype("<f4").tofile(os.path.join(work, "heights.f32")); weights.tofile(os.path.join(work, "weights.u8"))
    names = ["Meadow", "Path", "Rock", "Forest Floor", "Scree", "Strata", "Undergrowth"]; w = weights.reshape(-1, 8).mean(0) / 255; w[0] = 1 - w[1:].sum()
    print("heights", height.min().round(1), height.max().round(1), {n: f"{100 * v:.0f}%" for n, v in zip(names, w)})
if __name__ == "__main__": main(sys.argv[1], sys.argv[2])
