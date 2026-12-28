#!/usr/bin/env python3
"""Generates the Kompy mark: a lone octahedron, its faces in flat greys with
gaps between them and rounded corners. Writes assets/logo.svg (the mark alone) and
assets/app_icon.svg (on the macOS icon tile).

    python3 assets/icon.py
"""
import math
import os

TILE = "#151515"         # the icon tile, also the color of the cuts
C, R = 512, 330          # canvas center and half the mark's size (1024 grid)


def rounded(pts, r):
    """Closed path through `pts` with circular-arc corners of radius `r`."""
    d = []
    for i, p1 in enumerate(pts):
        p0, p2 = pts[i - 1], pts[(i + 1) % len(pts)]
        v1, v2 = (p0[0] - p1[0], p0[1] - p1[1]), (p2[0] - p1[0], p2[1] - p1[1])
        l1, l2 = math.hypot(*v1), math.hypot(*v2)
        u1, u2 = (v1[0] / l1, v1[1] / l1), (v2[0] / l2, v2[1] / l2)
        ang = math.acos(max(-1.0, min(1.0, u1[0] * u2[0] + u1[1] * u2[1])))
        t = min(r / math.tan(ang / 2), l1 / 2, l2 / 2)
        a = (p1[0] + u1[0] * t, p1[1] + u1[1] * t)
        b = (p1[0] + u2[0] * t, p1[1] + u2[1] * t)
        rr = t * math.tan(ang / 2)
        sweep = 0 if u1[0] * u2[1] - u1[1] * u2[0] > 0 else 1
        d.append(f"{'M' if i == 0 else 'L'}{a[0]:.2f},{a[1]:.2f} A{rr:.2f},{rr:.2f} 0 0 {sweep} {b[0]:.2f},{b[1]:.2f}")
    return " ".join(d) + " Z"


# The mark is a lone octahedron seen from above and a little turned (the
# view picked from the Platonic solids): the face toward you white, the rest
# in greys by how much light (from the top left) they catch, gaps between
# faces, rounded corners.
VIEW = (0.35, 0.25, 1.0)     # direction toward the viewer
UP = (0.0, 1.0, 0.0)
SPIN = 8                     # degrees, in the picture plane
TONES = ("#EDEDED", "#B4B4B4", "#7B7B7B", "#4E4E4E")
FACE_GAP = 0.9               # faces shrink toward their centres, leaving gaps


def _norm(v):
    l = math.sqrt(sum(c * c for c in v))
    return tuple(c / l for c in v)


def _cross(a, b):
    return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])


def _dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def faces():
    """Visible faces as (tone, polygon) in drawing order, centred on the canvas."""
    verts = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)]
    tris = [(a, b, c) for a in (0, 1) for b in (2, 3) for c in (4, 5)]
    z = _norm(VIEW)
    x = _norm(_cross(UP, z))
    y = _cross(z, x)
    cs, sn = math.cos(math.radians(SPIN)), math.sin(math.radians(SPIN))
    flat = [(_dot(v, x) * cs - _dot(v, y) * sn, _dot(v, x) * sn + _dot(v, y) * cs) for v in verts]
    light = _norm((-0.5, 0.8, 0.6))
    light = tuple(light[0] * x[i] + light[1] * y[i] + light[2] * z[i] for i in range(3))
    vis = []
    for t in tris:
        n = _norm([sum(verts[i][k] for i in t) for k in range(3)])   # through the face centre
        facing = _dot(n, z)
        if facing > 0.05:
            vis.append((facing, _dot(n, light), [flat[i] for i in t]))
    vis.sort(key=lambda f: f[0])
    front = max(f[0] for f in vis)
    others = sorted({round(f[1], 4) for f in vis if f[0] < front - 1e-6}, reverse=True)
    pts = [p for f in vis for p in f[2]]
    x0, x1, y0, y1 = min(p[0] for p in pts), max(p[0] for p in pts), min(p[1] for p in pts), max(p[1] for p in pts)
    k = 2 * R / max(x1 - x0, y1 - y0)
    mx, my = (x0 + x1) / 2, (y0 + y1) / 2
    out = []
    for facing, lit, poly in vis:
        if facing >= front - 1e-6:
            tone = TONES[0]
        else:
            i = others.index(round(lit, 4))
            tone = TONES[1 + min(i * 3 // max(1, len(others)), 2)]
        poly = [(C + (px - mx) * k, C - (py - my) * k) for px, py in poly]
        cx, cy = sum(p[0] for p in poly) / 3, sum(p[1] for p in poly) / 3
        out.append((tone, [(cx + (px - cx) * FACE_GAP, cy + (py - cy) * FACE_GAP) for px, py in poly]))
    return out


def mark(glass=False, **_):
    """The octahedron. `glass`: translucent white faces with bright edges, for
    glass surfaces (the splash and start window), brightest face most opaque."""
    out = []
    for tone, poly in faces():
        if glass:
            level = TONES.index(tone)
            alpha = (0.95, 0.34, 0.2, 0.12)[level]
            out.append(f'<path d="{rounded(poly, 26)}" fill="#FFFFFF" fill-opacity="{alpha}" stroke="#FFFFFF" stroke-opacity="0.3" stroke-width="6"/>')
        else:
            out.append(f'<path d="{rounded(poly, 26)}" fill="{tone}"/>')
    return "\n    ".join(out)


def app_icon(**kw):
    tile = kw.get("cut") or TILE
    return (
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" width="1024" height="1024">\n'
        f'  <rect x="100" y="100" width="824" height="824" rx="186" fill="{tile}"/>\n'
        f'  <g transform="translate(512 512) scale(0.8) translate(-512 -512)">\n    {mark(**kw)}\n  </g>\n</svg>\n'
    )


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    side = R * 2
    with open(os.path.join(here, "logo.svg"), "w") as f:
        f.write(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{C - R} {C - R} {side} {side}" width="64" height="64">\n    {mark()}\n</svg>\n')
    with open(os.path.join(here, "app_icon.svg"), "w") as f:
        f.write(app_icon())
    with open(os.path.join(here, "logo_glass.svg"), "w") as f:
        pad = 12  # room for the edge stroke
        f.write(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{C - R - pad} {C - R - pad} {side + 2 * pad} {side + 2 * pad}" width="64" height="64">\n    {mark(glass=True)}\n</svg>\n')


if __name__ == "__main__":
    main()
