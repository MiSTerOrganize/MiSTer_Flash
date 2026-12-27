"""Sort failed reference tests by how visible the difference is.

usage: visible.py <ruffle_tests dir>

A pixel counts only if no pixel within one step of it in the other image has
nearly its colour, both ways round. What is left out is an edge that is rounded
to the next pixel, or smoothed a little differently.
"""
import sys
from pathlib import Path

import numpy as np
from PIL import Image

NEAR = 24


def far(a, b):
    """Pixels of `a` with nothing like them around the same place in `b`."""
    h, w, _ = a.shape
    p = np.pad(b, ((1, 1), (1, 1), (0, 0)), mode="edge")
    # Between the darkest and the brightest neighbour counts as like them:
    # that is what smoothing gives.
    lo = np.full_like(a, 255)
    hi = np.zeros_like(a)
    for dy in range(3):
        for dx in range(3):
            n = p[dy : dy + h, dx : dx + w]
            lo = np.minimum(lo, n)
            hi = np.maximum(hi, n)
    return ((a < lo - NEAR) | (a > hi + NEAR)).any(axis=2)


root = Path(sys.argv[1])
rows = []
for actual in root.rglob("*.actual-tinyskia.png"):
    name = actual.name.removesuffix(".actual-tinyskia.png")
    want = actual.with_name(f"{name}.expected.png")
    known = actual.with_name(f"{name}.ruffle.png")
    if not want.exists():
        want = known
    if not want.exists():
        continue
    a, e = (np.asarray(Image.open(f).convert("RGBA")).astype(np.int16) for f in (actual, want))
    test = f"{actual.parent.relative_to(root)}/{name}"
    if a.shape != e.shape:
        rows.append((10**9, 0, test, "size"))
        continue
    seen = far(a, e) | far(e, a)
    off = int((np.abs(a - e).max(axis=2) > 2).sum())
    also = ""
    if known.exists() and known != want:
        k = np.asarray(Image.open(known).convert("RGBA")).astype(np.int16)
        if k.shape == a.shape:
            also = f"against Ruffle's own: {int((far(a, k) | far(k, a)).sum())}"
    ys, xs = np.nonzero(seen)
    box = f"x {xs.min()}..{xs.max()} y {ys.min()}..{ys.max()}" if len(xs) else ""
    rows.append((int(seen.sum()), off, test, f"{box} {also}"))
rows.sort(reverse=True)
print("visible  differing  test")
for seen, off, test, note in rows:
    print(f"{seen:7}  {off:9}  {test}  {note}")
print(sum(r[0] == 0 for r in rows), "of", len(rows), "have no visible difference")
