#!/usr/bin/env python3
"""Draw original Dutchman wizard artwork at Windows' common display scales.

Standard library only. The nozzle and layered hull echo assets/icon/dutchman-print.svg.
Run from any folder; a contact sheet is saved under .lane for visual review.
"""

import math
from pathlib import Path
import struct
import zlib

HERE = Path(__file__).resolve().parent
SCALES = (100, 125, 150, 175, 200, 250, 300)
INK = (14, 26, 36)
TEAL = (31, 122, 106)
AMBER = (217, 142, 43)
PAPER = (241, 245, 242)


class Canvas:
    def __init__(self, width, height, background):
        self.width, self.height = width, height
        self.rows = [bytearray(bytes(background) * width) for _ in range(height)]

    def span(self, y, left, right, color):
        if 0 <= y < self.height:
            left, right = max(0, left), min(self.width, right)
            if left < right:
                self.rows[y][left * 3:right * 3] = bytes(color) * (right - left)

    def polygon(self, points, color):
        for y in range(max(0, math.floor(min(p[1] for p in points))),
                       min(self.height, math.ceil(max(p[1] for p in points)))):
            intersections = []
            for (x1, y1), (x2, y2) in zip(points, points[1:] + points[:1]):
                if min(y1, y2) <= y + 0.5 < max(y1, y2):
                    intersections.append(x1 + (y + 0.5 - y1) * (x2 - x1) / (y2 - y1))
            intersections.sort()
            for left, right in zip(intersections[::2], intersections[1::2]):
                self.span(y, round(left), round(right), color)

    def rounded(self, left, top, right, bottom, radius, color):
        for y in range(max(0, math.floor(top)), min(self.height, math.ceil(bottom))):
            dy = max(top + radius - (y + 0.5), (y + 0.5) - (bottom - radius), 0)
            inset = radius - math.sqrt(max(0, radius * radius - dy * dy))
            self.span(y, round(left + inset), round(right - inset), color)

    def bmp(self, path):
        padding = b"\0" * (-self.width * 3 % 4)
        data = b"".join(bytes(row[i + channel] for i in range(0, len(row), 3)
                              for channel in (2, 1, 0)) + padding for row in reversed(self.rows))
        header = struct.pack("<2sIHHI", b"BM", 54 + len(data), 0, 0, 54)
        header += struct.pack("<IiiHHIIiiII", 40, self.width, self.height, 1, 24,
                              0, len(data), 3780, 3780, 0, 0)
        path.write_bytes(header + data)

    def png(self, path):
        def chunk(kind, data):
            return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
        path.write_bytes(b"\x89PNG\r\n\x1a\n" +
                         chunk(b"IHDR", struct.pack(">IIBBBBB", self.width, self.height, 8, 2, 0, 0, 0)) +
                         chunk(b"IDAT", zlib.compress(b"".join(b"\0" + row for row in self.rows))) +
                         chunk(b"IEND", b""))


def symbol(canvas, x, y, size):
    def polygon(points, color):
        canvas.polygon([(x + a * size, y + b * size) for a, b in points], color)

    def rounded(left, top, right, bottom, radius, color):
        canvas.rounded(x + left * size, y + top * size, x + right * size,
                       y + bottom * size, radius * size, color)

    rounded(0, 0, 1, 1, .2, PAPER)
    polygon([(.35, .16), (.65, .16), (.65, .35), (.55, .46), (.45, .46), (.35, .35)], TEAL)
    rounded(.35, .26, .65, .285, 0, PAPER)
    rounded(.465, .49, .535, .56, .035, AMBER)
    for left, right, top in ((.19, .81, .62), (.24, .76, .73), (.30, .70, .84)):
        rounded(left, top, right, top + .06, .03, INK)


def artwork(kind, scale):
    factor = scale / 100
    width, height = ((164, 314) if kind == "wizard" else (55, 55))
    canvas = Canvas(round(width * factor), round(height * factor), INK)
    if kind == "small":
        symbol(canvas, 3 * factor, 3 * factor, 49 * factor)
    else:
        # A wide layered hull at the foot balances the nozzle badge above it.
        for index in range(9):
            y = (218 + index * 10) * factor
            inset = (index * 5 - 26) * factor
            canvas.rounded(inset, y, canvas.width - inset, y + 3 * factor,
                           1.5 * factor, TEAL)
        canvas.rounded(18 * factor, 24 * factor, 46 * factor, 28 * factor, 2 * factor, AMBER)
        symbol(canvas, 24 * factor, 70 * factor, 116 * factor)
    return canvas


def main():
    for kind in ("wizard", "small"):
        for scale in SCALES:
            artwork(kind, scale).bmp(HERE / f"{kind}-{scale}.bmp")
    preview = Canvas(900, 628, PAPER)
    for column, scale in enumerate((100, 200)):
        large, small = artwork("wizard", scale), artwork("small", scale)
        x = column * 450
        for y, row in enumerate(large.rows):
            preview.rows[y][x * 3:(x + large.width) * 3] = row
        for y, row in enumerate(small.rows):
            preview.rows[y][(x + large.width) * 3:(x + large.width + small.width) * 3] = row
    lane = HERE.parents[1] / ".lane"
    lane.mkdir(exist_ok=True)
    preview.png(lane / "windows-wizard-preview.png")


if __name__ == "__main__":
    main()
