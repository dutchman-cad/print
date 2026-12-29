# Installer artwork

Original Dutchman Print artwork, licensed under the repository's
[Apache License 2.0](../../LICENSE). The letters are outlines from Open Sans 1.10
(copyright 2010-2011 Google Corporation, Apache License 2.0), saved in
`letters.json`; no font is embedded or needed to rebuild the picture.

Regenerate the SVG and the checked-in 640 × 440 and 1280 × 880 PNGs with
`python3 assets/dmg/make.py`. This needs ImageMagick with SVG support. The Mac
packager sets 72/144 dpi and combines both images into a multi-resolution TIFF
with `tiffutil`; it does not render text on the build machine.

The content window is 640 × 440 points. The 112-point app and Applications icons
are centered at (170, 192) and (470, 192). Their Finder labels sit on the two solid
`#858A87` plates from y=250 to y=278, with contrast checked against both black and
white. Keep these coordinates and `scripts/dmg-settings.py` together.

Ink `#0E1A24`, teal `#1F7A6A`, and amber `#D98E2B` frame the light drafting ground,
transfer arrow, installation heading, and first-open instructions. The window has
only the two installation items; instructions are part of the background.
