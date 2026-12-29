#!/usr/bin/env python3
"""Rebuild the original installer SVG and its PNGs. Requires ImageMagick with SVG support.

The lettering is drawn as outlines from letters.json (Open Sans, Apache License 2.0),
so no font is needed to rebuild it. The SVG uses no external fonts or images.
"""

import argparse
from html import escape
import json
from pathlib import Path
import subprocess

HERE = Path(__file__).resolve().parent
WIDTH, HEIGHT = 640, 440
LABEL_GROUND = "#858A87"
INK = "#0E1A24"
TITLE = "Drag Dutchman Print to Applications"
FIRST_OPEN = (
    "First time: open it, click Done, then",
    "System Settings > Privacy & Security > Open Anyway.",
)

LETTERS = json.loads((HERE / "letters.json").read_text(encoding="utf-8"))


def lettering(text: str, center: float, baseline: float, size: float, weight: str) -> str:
    font = LETTERS[weight]
    scale = size / font["units"]
    x = center - sum(font["glyphs"][char][0] for char in text) * scale / 2
    paths = []
    for char in text:
        advance, outline = font["glyphs"][char]
        if outline:
            paths.append(f'<path transform="translate({x:.3f} {baseline}) scale({scale:.5f} {-scale:.5f})" '
                         f'd="{outline}"/>')
        x += advance * scale
    return (f'<g aria-label="{escape(text, quote=True)}" fill="{INK}">\n' + "\n".join(paths) + "\n</g>")


def svg() -> str:
    title = lettering(TITLE, 320, 96, 27, "semibold")
    first = lettering(FIRST_OPEN[0], 320, 352, 16, "regular")
    second = lettering(FIRST_OPEN[1], 320, 378, 16, "regular")
    return f'''<svg xmlns="http://www.w3.org/2000/svg" width="640" height="440" viewBox="0 0 640 440">
  <title>Dutchman Print installation</title>
  <desc>Drag Dutchman Print to Applications. First time: open it, click Done, then System Settings &gt; Privacy &amp; Security &gt; Open Anyway.</desc>
  <!-- Original artwork, Apache-2.0. Letter outlines: Open Sans, Apache-2.0. Rebuild with make.py. -->
  <defs>
    <pattern id="grid" width="32" height="32" patternUnits="userSpaceOnUse">
      <path d="M32 0H0V32" fill="none" stroke="#1F7A6A" stroke-opacity=".06"/>
    </pattern>
  </defs>
  <path fill="#F4F6F3" d="M0 0H640V440H0Z"/>
  <path fill="url(#grid)" d="M0 0H640V440H0Z"/>
  <path fill="#0E1A24" d="M0 0H640V36H0Z"/>
  <path d="M48 18H284M356 18H592" stroke="#1F7A6A" stroke-width="2"/>
  <path fill="#D98E2B" d="M320 11 327 18 320 25 313 18Z"/>
  {title}
  <g fill="none" stroke="#1F7A6A" stroke-width="2" opacity=".35">
    <path d="M104 146V128H122M218 128H236V146"/>
    <path d="M404 146V128H422M518 128H536V146"/>
  </g>
  <path d="M274 192H366M346 172 366 192 346 212" fill="none" stroke="#1F7A6A"
        stroke-width="7" stroke-linecap="round" stroke-linejoin="round"/>
  <!-- Solid label ground: black labels >= 4.5:1 and white labels >= 3:1. -->
  <path id="label-ground" fill="{LABEL_GROUND}" d="M106 250H234A14 14 0 0 1 234 278H106A14 14 0 0 1 106 250ZM406 250H534A14 14 0 0 1 534 278H406A14 14 0 0 1 406 250Z"/>
  <path d="M292 312H348" stroke="#D98E2B" stroke-width="3" stroke-linecap="round"/>
  {first}
  {second}
</svg>
'''


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--svg-only", action="store_true", help="Write the vector source without rendering PNGs.")
    args = parser.parse_args()
    source = HERE / "background.svg"
    source.write_text(svg(), encoding="utf-8")
    if not args.svg_only:
        for scale, suffix in ((1, ""), (2, "@2x")):
            subprocess.run(["magick", "-background", "none", "-density", str(96 * scale),
                            str(source), "-resize", f"{WIDTH * scale}x{HEIGHT * scale}!",
                            "-units", "PixelsPerInch", "-density", str(72 * scale),
                            f"PNG32:{HERE / ('background' + suffix + '.png')}"], check=True)


if __name__ == "__main__":
    main()
