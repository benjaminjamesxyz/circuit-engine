#!/usr/bin/env python3
"""Zoom contact sheets for the example gallery.

For every example: find the label-densest window of the drawing, crop it from
a rendered PNG, and lay four crops per sheet so the zoomed detail is legible.

Usage: zoom.py <svg-dir> <png-dir> <sheet-dir>
  svg-dir  holds <name>.light.svg (used to locate the labels)
  png-dir  holds <name>.light.png (the pixels; render them at 3x for a zoom)
The crop scale is taken from the PNG, so any rasterisation factor works.
"""
import glob
import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import geom_audit as geom  # noqa: E402
from PIL import Image, ImageDraw  # noqa: E402

ZOOM = 3
WIN_W, WIN_H = 170, 120


def hotspot(doc):
    """Window (x, y, w, h) in SVG units with the most labels in it."""
    cw, ch = doc.width, doc.height
    w = min(WIN_W, cw)
    h = min(WIN_H, ch)
    boxes = [t["box"] for t in doc.texts]
    segs = [s for g in doc.glyphs for s in g["segs"]]
    best, best_score = None, -1
    for b in boxes:
        for dx in (-70, 0, 70):
            for dy in (-50, 0, 50):
                x = max(0, min(b[0] + dx, cw - w))
                y = max(0, min(b[1] + dy, ch - h))
                win = (x, y, x + w, y + h)
                score = sum(1 for t in boxes if geom.rect_overlap(t, win) > 0)
                score += 0.15 * sum(1 for s in segs if geom.seg_box_hit(s[0], s[1], win))
                if score > best_score:
                    best, best_score = win, score
    if best is None:
        best = (0, 0, cw, ch)
    # best is (x0, y0, x1, y1): hand back (x, y, w, h)
    return (best[0], best[1], best[2] - best[0], best[3] - best[1])


def main():
    global SVG_DIR, PNG_DIR, SHEET_DIR
    SVG_DIR, PNG_DIR, SHEET_DIR = sys.argv[1:4]
    os.makedirs(SHEET_DIR, exist_ok=True)
    items = []
    for svg in sorted(glob.glob(os.path.join(SVG_DIR, "*.light.svg"))):
        name = os.path.basename(svg)[: -len(".light.svg")]
        png = os.path.join(PNG_DIR, f"{name}.light.png")
        if not os.path.exists(png):
            print(f"skip {name}: no {png}")
            continue
        doc = geom.parse_svg(open(svg).read())
        x, y, w, h = hotspot(doc)
        im = Image.open(png)
        s = im.width / doc.width  # raster scale of the PNG
        crop = im.crop(
            (int(x * s), int(y * s), int((x + w) * s), int((y + h) * s))
        ).convert("RGB")
        items.append((name, crop))
    # four crops per sheet, two by two
    per = 4
    for i in range(0, len(items), per):
        chunk = items[i: i + per]
        cw = max(c.width for _, c in chunk)
        ch = max(c.height for _, c in chunk)
        sheet = Image.new("RGB", (cw * 2 + 30, ch * 2 + 60), "white")
        d = ImageDraw.Draw(sheet)
        for k, (name, c) in enumerate(chunk):
            px = (k % 2) * (cw + 10) + 10
            py = (k // 2) * (ch + 30) + 25
            d.text((px, py - 16), f"{name}  zoom {ZOOM}x", fill="black")
            sheet.paste(c, (px, py))
        out = os.path.join(SHEET_DIR, f"sheet{i // per + 1}.png")
        sheet.save(out)
        print(out, sheet.size, [n for n, _ in chunk])


if __name__ == "__main__":
    main()
