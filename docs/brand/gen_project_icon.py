"""Icona dei file di progetto (`.oxideprj`): un foglio chiaro con l'angolo
piegato e il segno OE arancione, come le icone dei documenti di Windows.

Uso: python gen_project_icon.py
Scrive `icon/oxideprj.ico` e `icon/oxideprj-256.png`, e copia l'icona in
`crates/oxide_editor/assets/brand/`, dove `build.rs` la incorpora nell'editor
(risorsa 2, quella che Esplora risorse mostra sui file).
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
