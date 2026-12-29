#!/usr/bin/env python3
"""Rebuild the icon files from dutchman-print.svg. Needs ImageMagick with librsvg, and Pillow."""

from pathlib import Path
import subprocess
import tempfile

from PIL import Image

HERE = Path(__file__).resolve().parent


def main() -> None:
    with tempfile.TemporaryDirectory() as folder:
        large = Path(folder) / "icon.png"
        subprocess.run(["magick", "-background", "none", str(HERE / "dutchman-print.svg"),
                        "-resize", "1024x1024", f"PNG32:{large}"], check=True)
        with Image.open(large) as source:
            icon = source.convert("RGBA")
    icon.resize((256, 256), Image.Resampling.LANCZOS).save(HERE / "dutchman-print-256.png", optimize=True)
    icon.resize((64, 64), Image.Resampling.LANCZOS).save(HERE / "dutchman-print-64.png", optimize=True)
    icon.save(HERE / "DutchmanPrint.icns")
    icon.save(HERE / "DutchmanPrint.ico", sizes=[(n, n) for n in (16, 20, 24, 32, 40, 48, 64, 128, 256)])


if __name__ == "__main__":
    main()
