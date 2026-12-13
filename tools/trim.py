#!/usr/bin/env python3
"""Trim an SVG to the pixels it actually draws.

The engine pads every canvas for labels and rail symbols, so a rendered
figure can sit in a lot of empty space. This rewrites the viewBox (and the
width/height attributes) to the drawn content plus a margin, which is what
you want for a README image.

Usage: trim.py <in.svg> <out.svg> [margin]
Needs rsvg-convert (librsvg) and Pillow.
"""
import os
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from PIL import Image, ImageChops  # noqa: E402


def background(svg: str) -> tuple:
    """The colour of the canvas rect the renderer paints first."""
    m = re.search(r'<rect[^>]*fill="(#\w+)"', svg)
    if not m:
        return (255, 255, 255)
    h = m.group(1).lstrip("#")
    return tuple(int(h[i: i + 2], 16) for i in (0, 2, 4))


def content_box(svg: str) -> tuple:
    """Bounding box of everything that is not the background colour."""
    with tempfile.NamedTemporaryFile(suffix=".svg", mode="w", delete=False) as tmp:
        tmp.write(svg)
        src = tmp.name
    with tempfile.NamedTemporaryFile(suffix=".png", delete=False) as tmp:
        png = tmp.name
    try:
        subprocess.run(["rsvg-convert", "-z", "1", src, "-o", png], check=True)
        im = Image.open(png).convert("RGB")
        flat = Image.new("RGB", im.size, background(svg))
        return ImageChops.difference(im, flat).getbbox() or (0, 0, im.width, im.height)
    finally:
        os.unlink(src)
        os.unlink(png)


def main():
    src, dst = sys.argv[1], sys.argv[2]
    margin = float(sys.argv[3]) if len(sys.argv) > 3 else 10.0
    svg = open(src, encoding="utf-8").read()
    x0, y0, x1, y1 = content_box(svg)
    vx = max(0.0, x0 - margin)
    vy = max(0.0, y0 - margin)
    w = max(1.0, (x1 - x0) + 2 * margin)
    h = max(1.0, (y1 - y0) + 2 * margin)
    out = re.sub(r'viewBox="[^"]*"', f'viewBox="{vx:g} {vy:g} {w:g} {h:g}"', svg, count=1)
    out = re.sub(r'width="[^"]*"', f'width="{w:g}"', out, count=1)
    out = re.sub(r'height="[^"]*"', f'height="{h:g}"', out, count=1)
    open(dst, "w", encoding="utf-8").write(out)
    print(f"{dst}: viewBox {vx:g} {vy:g} {w:g} {h:g}  (content was {x1 - x0}x{y1 - y0})")


if __name__ == "__main__":
    main()
