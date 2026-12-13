#!/usr/bin/env python3
"""Crop a region out of a rendered SVG.

Usage: crop.py <svg> <x> <y> <w> <h> <out.png> [zoom]
Coordinates are in SVG user units; zoom is the rasterisation factor.
"""
import subprocess
import sys
from PIL import Image

svg, x, y, w, h, out = sys.argv[1:7]
x, y, w, h = float(x), float(y), float(w), float(h)
zoom = float(sys.argv[7]) if len(sys.argv) > 7 else 3.0
png = "/tmp/qa/_crop_full.png"
subprocess.run(["rsvg-convert", "-z", str(zoom), svg, "-o", png], check=True)
im = Image.open(png)
box = (int(x * zoom), int(y * zoom), int((x + w) * zoom), int((y + h) * zoom))
box = (max(0, box[0]), max(0, box[1]), min(im.width, box[2]), min(im.height, box[3]))
im.crop(box).save(out)
print(out, im.size, box)
