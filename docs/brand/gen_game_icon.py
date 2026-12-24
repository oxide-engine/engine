"""The icon a packaged game has until its project chooses one: the mark in white
on the dark tile, so nobody takes a game for the editor (which is orange).

Usage: python gen_game_icon.py
Writes `icon/oxide-game.ico` and `icon/oxide-game-256.png`, and copies the icon to
`crates/oxide_project/assets/game.ico`, where the packager and the runtime embed it.
"""

import shutil
from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent
ENGINE = HERE.parent.parent / "crates" / "oxide_project" / "assets"
SIZES = [16, 24, 32, 48, 64, 128, 256]


def main() -> None:
    mark = Image.open(HERE / "mark" / "oxide-mark-white-on-dark.png").convert("RGBA")
    mark.resize((256, 256), Image.LANCZOS).save(HERE / "icon" / "oxide-game-256.png")
    mark.save(HERE / "icon" / "oxide-game.ico", sizes=[(size, size) for size in SIZES])
    ENGINE.mkdir(exist_ok=True)
    shutil.copyfile(HERE / "icon" / "oxide-game.ico", ENGINE / "game.ico")


if __name__ == "__main__":
    main()
