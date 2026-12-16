"""Icon of the project files (`.oxideprj`): a light sheet with a folded corner
and the orange OE mark, like the Windows document icons.

Usage: python gen_project_icon.py
Writes `icon/oxideprj.ico` and `icon/oxideprj-256.png`, and copies the icon to
`crates/oxide_editor/assets/brand/`, where `build.rs` embeds it in the editor
(resource 2, the one File Explorer shows on the files).
"""

from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent
EDITOR = HERE.parent.parent / "crates" / "oxide_editor" / "assets" / "brand"
MARK = HERE / "mark" / "oxide-mark-orange.png"

PAPER = (242, 238, 234, 255)
FOLD = (214, 206, 199, 255)
EDGE = (140, 128, 120, 255)
SIZE = 1024


def draw() -> Image.Image:
    image = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    left, top, right, bottom = 150, 40, 874, 984
    fold = 230
    page = [(left, top), (right - fold, top), (right, top + fold), (right, bottom), (left, bottom)]
    draw.polygon(page, fill=PAPER)
    draw.line(page + [page[0]], fill=EDGE, width=20, joint="curve")
    corner = [(right - fold, top), (right - fold, top + fold), (right, top + fold)]
    draw.polygon(corner, fill=FOLD)
    draw.line(corner + [corner[0]], fill=EDGE, width=20, joint="curve")
    mark = Image.open(MARK).convert("RGBA")
    side = 560
    mark = mark.resize((side, side), Image.LANCZOS)
    image.alpha_composite(mark, ((left + right - side) // 2, bottom - side - 110))
    return image


def main() -> None:
    big = draw()
    (HERE / "icon").mkdir(exist_ok=True)
    big.resize((256, 256), Image.LANCZOS).save(HERE / "icon" / "oxideprj-256.png")
    sizes = [(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)]
    big.save(HERE / "icon" / "oxideprj.ico", sizes=sizes)
    big.save(EDITOR / "oxideprj.ico", sizes=sizes)


if __name__ == "__main__":
    main()
