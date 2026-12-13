#!/usr/bin/env python3
"""SVG geometry auditor for the `cir` engine.

Renders each .cir file with the given `cir` binary and checks the produced
SVG for the defect classes that matter for schematics:

  text-wire     a label box overlaps a wire
  text-glyph    a label box overlaps a part glyph
  text-text     two labels overlap
  wire-overlap  two differently coloured wires run on top of each other
  cross-no-hop  two differently coloured wires cross without a hop arc
  no-junction   a T-junction of same-coloured wires without a junction dot
  off-canvas    an element sticks out of the viewBox

Usage: geom_audit.py [--max N] <cir-binary> <file.cir> ...
Prints one line per issue and a final "TOTAL ISSUES n".
Exits 1 when the issue count exceeds --max (default 0: any issue fails), so
CI can hold the line while known seams stay inside a budget.
"""
import math
import os
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

SVG = "{http://www.w3.org/2000/svg}"
ARROW = "flow-arrow"


# ----------------------------------------------------------------- geometry
def shrink(box, m):
    x0, y0, x1, y1 = box
    return (x0 + m, y0 + m, x1 - m, y1 - m)


def rect_overlap(a, b):
    """Area of the intersection of two (x0,y0,x1,y1) boxes."""
    x0 = max(a[0], b[0]); y0 = max(a[1], b[1])
    x1 = min(a[2], b[2]); y1 = min(a[3], b[3])
    if x1 <= x0 or y1 <= y0:
        return 0.0
    return (x1 - x0) * (y1 - y0)


def seg_box_hit(a, b, box):
    """True when segment a-b touches the box (endpoint inside or crossing)."""
    x0, y0, x1, y1 = box
    for p in (a, b):
        if x0 <= p[0] <= x1 and y0 <= p[1] <= y1:
            return True
    edges = [((x0, y0), (x1, y0)), ((x1, y0), (x1, y1)),
             ((x1, y1), (x0, y1)), ((x0, y1), (x0, y0))]
    for e0, e1 in edges:
        if seg_seg_hit(a, b, e0, e1):
            return True
    return False


def _orient(p, q, r):
    v = (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    return 0 if abs(v) < 1e-9 else (1 if v > 0 else 2)


def _on_seg(p, q, r):
    """True when collinear point r lies on segment p-q."""
    if _orient(p, q, r) != 0:
        return False
    return (min(p[0], q[0]) - 1e-9 <= r[0] <= max(p[0], q[0]) + 1e-9 and
            min(p[1], q[1]) - 1e-9 <= r[1] <= max(p[1], q[1]) + 1e-9)


def seg_seg_hit(p1, q1, p2, q2):
    o1 = _orient(p1, q1, p2); o2 = _orient(p1, q1, q2)
    o3 = _orient(p2, q2, p1); o4 = _orient(p2, q2, q1)
    if o1 != o2 and o3 != o4:
        return True
    if o1 == 0 and _on_seg(p1, q1, p2):
        return True
    if o2 == 0 and _on_seg(p1, q1, q2):
        return True
    if o3 == 0 and _on_seg(p2, q2, p1):
        return True
    if o4 == 0 and _on_seg(p2, q2, q1):
        return True
    return False


def circle_box_hit(c, r, box):
    """True when a circle touches a box (closest point of the box)."""
    x0, y0, x1, y1 = box
    cx = min(max(c[0], x0), x1)
    cy = min(max(c[1], y0), y1)
    return math.hypot(c[0] - cx, c[1] - cy) <= r


def seg_cross_point(p1, q1, p2, q2):
    """Interior crossing point of two segments, or None."""
    d1 = (q1[0] - p1[0], q1[1] - p1[1])
    d2 = (q2[0] - p2[0], q2[1] - p2[1])
    den = d1[0] * d2[1] - d1[1] * d2[0]
    if abs(den) < 1e-9:
        return None
    t = ((p2[0] - p1[0]) * d2[1] - (p2[1] - p1[1]) * d2[0]) / den
    u = ((p2[0] - p1[0]) * d1[1] - (p2[1] - p1[1]) * d1[0]) / den
    if 1e-6 < t < 1 - 1e-6 and 1e-6 < u < 1 - 1e-6:
        return (p1[0] + t * d1[0], p1[1] + t * d1[1])
    return None


def collinear_overlap(a1, a2, b1, b2):
    """Length of the shared run of two collinear segments (0 if not collinear)."""
    if _orient(a1, a2, b1) != 0 or _orient(a1, a2, b2) != 0:
        return 0.0
    dx, dy = a2[0] - a1[0], a2[1] - a1[1]
    length = math.hypot(dx, dy)
    if length < 1e-9:
        return 0.0
    ux, uy = dx / length, dy / length
    t1 = 0.0
    t2 = length
    tb1 = (b1[0] - a1[0]) * ux + (b1[1] - a1[1]) * uy
    tb2 = (b2[0] - a1[0]) * ux + (b2[1] - a1[1]) * uy
    lo, hi = min(tb1, tb2), max(tb1, tb2)
    return max(0.0, min(t2, hi) - max(t1, lo))


# ------------------------------------------------------------------- parsing
def arc_points(x1, y1, rx, ry, phi, fa, fs, x2, y2, n=20):
    """Sample an SVG elliptical arc (endpoint parameterisation, F.6.5)."""
    if rx == 0 or ry == 0:
        return [(x1, y1), (x2, y2)]
    rx, ry = abs(rx), abs(ry)
    p = math.radians(phi)
    cosp, sinp = math.cos(p), math.sin(p)
    dx2, dy2 = (x1 - x2) / 2.0, (y1 - y2) / 2.0
    x1p = cosp * dx2 + sinp * dy2
    y1p = -sinp * dx2 + cosp * dy2
    lam = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry)
    if lam > 1:
        s = math.sqrt(lam)
        rx, ry = rx * s, ry * s
    num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p
    den = rx * rx * y1p * y1p + ry * ry * x1p * x1p
    coef = math.sqrt(max(0.0, num / den)) if den else 0.0
    if fa == fs:
        coef = -coef
    cxp = coef * rx * y1p / ry
    cyp = -coef * ry * x1p / rx
    cx = cosp * cxp - sinp * cyp + (x1 + x2) / 2.0
    cy = sinp * cxp + cosp * cyp + (y1 + y2) / 2.0

    def ang(ux, uy, vx, vy):
        dot = ux * vx + uy * vy
        n = math.hypot(ux, uy) * math.hypot(vx, vy)
        if n == 0:
            return 0.0
        a = math.acos(max(-1.0, min(1.0, dot / n)))
        return -a if ux * vy - uy * vx < 0 else a

    th1 = ang(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dth = ang((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not fs and dth > 0:
        dth -= 2 * math.pi
    elif fs and dth < 0:
        dth += 2 * math.pi
    out = []
    for i in range(n + 1):
        t = th1 + dth * i / n
        px = cx + rx * math.cos(t) * cosp - ry * math.sin(t) * sinp
        py = cy + rx * math.cos(t) * sinp + ry * math.sin(t) * cosp
        out.append((px, py))
    return out


def parse_path(d):
    """Return (polyline points, arc sample points, hop centres) for a 'd'."""
    pts = []
    arcs = []
    hops = []
    prev = None
    for m in re.finditer(r"([MLAZ])([^MLAZ]*)", d or ""):
        cmd = m.group(1)
        nums = [float(x) for x in re.findall(r"-?\d+\.?\d*(?:e-?\d+)?", m.group(2))]
        if cmd == "M" and len(nums) >= 2:
            prev = (nums[0], nums[1]); pts.append(prev)
        elif cmd == "L" and len(nums) >= 2:
            prev = (nums[0], nums[1]); pts.append(prev)
        elif cmd == "A" and len(nums) >= 7 and prev is not None:
            end = (nums[5], nums[6])
            hops.append(((prev[0] + end[0]) / 2.0, (prev[1] + end[1]) / 2.0))
            if prev != end:
                arcs.extend(arc_points(prev[0], prev[1], nums[0], nums[1], nums[2],
                                       nums[3], nums[4], end[0], end[1])[1:-1])
            prev = end
    return pts, arcs, hops


def transform_of(g):
    """Parse a transform attribute into an affine matrix (a,b,c,d,e,f)."""
    t = g.get("transform") or ""
    m = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
    for name, args in re.findall(r"(translate|rotate)\(([^)]*)\)", t):
        nums = [float(x) for x in re.findall(r"-?\d+\.?\d*", args)]
        if name == "translate" and nums:
            m = compose(m, (1.0, 0.0, 0.0, 1.0, nums[0], nums[1] if len(nums) > 1 else 0.0))
        elif name == "rotate" and nums:
            r = math.radians(nums[0])
            m = compose(m, (math.cos(r), math.sin(r), -math.sin(r), math.cos(r), 0.0, 0.0))
    return m


def compose(p, c):
    """p o c: apply c first, then p."""
    return (
        p[0] * c[0] + p[2] * c[1],
        p[1] * c[0] + p[3] * c[1],
        p[0] * c[2] + p[2] * c[3],
        p[1] * c[2] + p[3] * c[3],
        p[0] * c[4] + p[2] * c[5] + p[4],
        p[1] * c[4] + p[3] * c[5] + p[5],
    )


IDENT = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0)


def apply(m, p):
    return (m[0] * p[0] + m[2] * p[1] + m[4],
            m[1] * p[0] + m[3] * p[1] + m[5])


def poly_points(s):
    out = []
    for pair in s.split():
        if "," in pair:
            x, y = pair.split(",")
            out.append((float(x), float(y)))
    return out


class Doc:
    def __init__(self):
        self.wires = []      # {pts, hops, color, kind}
        self.glyphs = []     # {segs, kind}
        self.texts = []      # {box, text, size, kind}
        self.dots = []       # junction dots
        self.width = 0.0
        self.height = 0.0


def parse_svg(svg_text):
    root = ET.fromstring(svg_text)
    doc = Doc()
    vb = (root.get("viewBox") or "0 0 0 0").split()
    doc.width, doc.height = float(vb[2]), float(vb[3])

    def walk(el, mat, in_part, in_group=False, stroke=""):
        for child in el:
            tag = child.tag.replace(SVG, "")
            ctx = mat
            cstroke = child.get("stroke") or stroke
            if tag == "g":
                gm = compose(mat, transform_of(child))
                # a part group carries a rotate(); a multi-line group is a
                # rail symbol (glyph, not wire)
                is_part = ("rotate(" in (child.get("transform") or "") or
                           len(child.findall(SVG + "line")) >= 2)
                walk(child, gm, in_part or is_part, True, cstroke)
                continue
            if tag == "path":
                pts, arcs, hops = parse_path(child.get("d"))
                if in_part:
                    pts = pts + arcs
                    pts = [apply(ctx, q) for q in pts]
                    if len(pts) >= 2:
                        doc.glyphs.append({"segs": list(zip(pts, pts[1:])), "kind": "glyph", "boxes": [], "circles": []})
                else:
                    pts = [apply(ctx, q) for q in pts]
                    hops = [apply(ctx, h) for h in hops]
                    if len(pts) >= 2:
                        doc.wires.append({
                            "pts": pts, "hops": hops,
                            "color": cstroke, "kind": "wire",
                        })
            elif tag == "line":
                a = apply(ctx, (float(child.get("x1")), float(child.get("y1"))))
                b = apply(ctx, (float(child.get("x2")), float(child.get("y2"))))
                if in_part or not in_group:
                    # a rail bar drawn straight under the root is a symbol
                    doc.glyphs.append({"segs": [(a, b)], "kind": "glyph", "boxes": [], "circles": []})
                else:
                    doc.wires.append({
                        "pts": [a, b], "hops": [],
                        "color": cstroke, "kind": "stub",
                    })
            elif tag in ("polyline", "polygon"):
                if (child.get("class") or "") == ARROW:
                    continue
                pts = [apply(ctx, p) for p in poly_points(child.get("points") or "")]
                if len(pts) >= 2:
                    segs = list(zip(pts, pts[1:]))
                    if tag == "polygon":
                        segs.append((pts[-1], pts[0]))
                    doc.glyphs.append({"segs": segs, "kind": "glyph", "boxes": [], "circles": []})
            elif tag == "circle":
                c = apply(ctx, (float(child.get("cx")), float(child.get("cy"))))
                r = float(child.get("r") or 0)
                if in_part:
                    doc.glyphs.append({
                        "segs": [], "kind": "glyph-circle", "boxes": [],
                        "circles": [(c, r)],
                    })
                elif abs(r - 3.2) < 0.01:
                    doc.dots.append(c)
            elif tag == "text":
                content = "".join(child.itertext()).strip()
                size = float(child.get("font-size") or 11)
                weight = child.get("font-weight") or "400"
                bold = weight.isdigit() and int(weight) >= 600
                w = len(content) * size * (0.60 if bold else 0.55)
                x, y = apply(ctx, (float(child.get("x")), float(child.get("y"))))
                anchor = child.get("text-anchor") or "start"
                if anchor == "middle":
                    left = x - w / 2
                elif anchor == "end":
                    left = x - w
                else:
                    left = x
                if in_part:
                    ax, ay = x, y  # already transformed
                    doc.glyphs.append({
                        "segs": [], "kind": "glyph-text",
                        "boxes": [(ax - w / 2, ay - 0.78 * size, ax + w / 2, ay + 0.22 * size)],
                        "circles": [],
                    })
                    continue
                doc.texts.append({
                    "box": (left, y - 0.78 * size, left + w, y + 0.22 * size),
                    "text": content, "size": size, "kind": "label",
                })

    walk(root, IDENT, False)
    return doc


# -------------------------------------------------------------------- checks
def audit(doc, name):
    issues = []

    def add(kind, msg):
        issues.append(f"{name}: {kind}: {msg}")

    # off-canvas
    def off(points, what):
        for p in points:
            if (p[0] < -0.5 or p[1] < -0.5 or
                    p[0] > doc.width + 0.5 or p[1] > doc.height + 0.5):
                add("off-canvas", f"{what} at ({p[0]:.1f},{p[1]:.1f}) "
                                 f"canvas={doc.width:.0f}x{doc.height:.0f}")
                return

    for t in doc.texts:
        b = t["box"]
        off([(b[0], b[1]), (b[2], b[3])], f"text {t['text']!r}")
    for w in doc.wires:
        off(w["pts"], "wire")
    for g in doc.glyphs:
        for a, b in g["segs"]:
            off([a, b], "glyph")
        for bx in g.get("boxes", []):
            off([(bx[0], bx[1]), (bx[2], bx[3])], "glyph text")
        for c, r in g.get("circles", []):
            off([(c[0] - r, c[1] - r), (c[0] + r, c[1] + r)], "glyph circle")

    # text-text
    for i in range(len(doc.texts)):
        for j in range(i + 1, len(doc.texts)):
            t1, t2 = doc.texts[i], doc.texts[j]
            if rect_overlap(t1["box"], t2["box"]) > 1.0:
                add("text-text", f"{t1['text']!r} overlaps {t2['text']!r}")

    # text-wire (2px tolerance: a hairline clearance is not a collision)
    for t in doc.texts:
        box = shrink(t["box"], 2.0)
        for w in doc.wires:
            hit = False
            for a, b in zip(w["pts"], w["pts"][1:]):
                if seg_box_hit(a, b, box):
                    hit = True
                    break
            if hit:
                add("text-wire", f"{t['text']!r} at ({t['box'][0]:.0f},{t['box'][1]:.0f}) sits on a wire")

    # text-glyph (2px tolerance)
    for t in doc.texts:
        box = shrink(t["box"], 2.0)
        for g in doc.glyphs:
            hit = False
            for a, b in g["segs"]:
                if seg_box_hit(a, b, box):
                    hit = True
                    break
            if not hit:
                for bx in g.get("boxes", []):
                    if rect_overlap(box, bx) > 1.0:
                        hit = True
                        break
            if not hit:
                for c, r in g.get("circles", []):
                    if circle_box_hit(c, r, box):
                        hit = True
                        break
            if hit:
                add("text-glyph", f"{t['text']!r} at ({t['box'][0]:.0f},{t['box'][1]:.0f}) sits on a glyph")

    # wire-overlap (different colours only: same colour may be one net)
    for i in range(len(doc.wires)):
        for j in range(i + 1, len(doc.wires)):
            w1, w2 = doc.wires[i], doc.wires[j]
            if w1["color"] == w2["color"]:
                continue
            for a1, b1 in zip(w1["pts"], w1["pts"][1:]):
                for a2, b2 in zip(w2["pts"], w2["pts"][1:]):
                    ov = collinear_overlap(a1, b1, a2, b2)
                    if ov > 3.0:
                        mid = ((a1[0] + a2[0]) / 2.0, (a1[1] + a2[1]) / 2.0)
                        add("wire-overlap", f"{ov:.1f}px shared run at "
                                           f"({mid[0]:.0f},{mid[1]:.0f}) "
                                           f"({w1['color']} vs {w2['color']})")

    # cross-no-hop
    for i in range(len(doc.wires)):
        for j in range(i + 1, len(doc.wires)):
            w1, w2 = doc.wires[i], doc.wires[j]
            if w1["color"] == w2["color"]:
                continue
            for a1, b1 in zip(w1["pts"], w1["pts"][1:]):
                for a2, b2 in zip(w2["pts"], w2["pts"][1:]):
                    p = seg_cross_point(a1, b1, a2, b2)
                    if p is None:
                        continue
                    near = any(math.hypot(h[0] - p[0], h[1] - p[1]) <= 9.0
                               for h in w1["hops"] + w2["hops"])
                    if not near:
                        add("cross-no-hop", f"crossing at ({p[0]:.1f},{p[1]:.1f}) "
                                            f"without a hop arc")

    # no-junction: an endpoint of one wire landing inside another (same colour)
    seen_t = set()
    for i in range(len(doc.wires)):
        for j in range(len(doc.wires)):
            if i == j:
                continue
            w1, w2 = doc.wires[i], doc.wires[j]
            if w1["color"] != w2["color"]:
                continue
            # only a wire END can form a T; a bend is just a corner
            for p in (w1["pts"][0], w1["pts"][-1]):
                for a, b in zip(w2["pts"], w2["pts"][1:]):
                    if not _on_seg(a, b, p):
                        continue
                    if (abs(p[0] - a[0]) < 0.5 and abs(p[1] - a[1]) < 0.5) or \
                       (abs(p[0] - b[0]) < 0.5 and abs(p[1] - b[1]) < 0.5):
                        continue  # shared corner
                    if any(math.hypot(d[0] - p[0], d[1] - p[1]) <= 16.0 for d in doc.dots):
                        continue
                    # a short segment fed at its middle is a power/ground bar
                    # (rail symbol), not a wire branch: no dot expected
                    if math.hypot(a[0] - b[0], a[1] - b[1]) <= 40.0:
                        continue  # short bar fed from the middle: a rail symbol
                    key = (round(p[0], 1), round(p[1], 1))
                    if key in seen_t:
                        continue
                    seen_t.add(key)
                    add("no-junction", f"T-junction at ({p[0]:.1f},{p[1]:.1f}) "
                                       f"without a dot [{w1['color']}|{w1['pts'][0]}-{w1['pts'][-1]}] "
                                       f"vs [{w2['color']}|{w2['pts'][0]}-{w2['pts'][-1]}]")
    return issues


def main():
    argv = sys.argv[1:]
    budget = 0
    if "--max" in argv:
        i = argv.index("--max")
        budget = int(argv[i + 1])
        del argv[i: i + 2]
    if len(argv) < 2:
        print(__doc__)
        return 2
    binary = argv[0]
    files = argv[1:]
    total = 0
    for f in files:
        with tempfile.NamedTemporaryFile(suffix=".svg", delete=False) as tmp:
            out = tmp.name
        r = subprocess.run([binary, "draw", f, "-o", out], capture_output=True, text=True)
        if r.returncode != 0:
            print(f"{f}: DRAW FAILED: {r.stderr.strip()}")
            total += 1
            os.unlink(out)
            continue
        svg = open(out, encoding="utf-8").read()
        os.unlink(out)
        doc = parse_svg(svg)
        for issue in audit(doc, os.path.basename(f)):
            print(issue)
            total += 1
    print(f"TOTAL ISSUES {total}")
    if total > budget:
        print(f"FAIL: {total} issues exceed the budget of {budget}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
