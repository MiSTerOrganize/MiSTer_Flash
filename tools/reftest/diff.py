"""Show where a failed reference test differs: python diff.py <test_dir> [image name]

Prints the box of differing pixels and a few examples (ours / expected).
The framework leaves <name>.actual-tinyskia.png beside each failing test.
"""
import sys
from pathlib import Path

from PIL import Image

d = Path(sys.argv[1])
for actual in sorted(d.glob("*.actual-tinyskia.png")):
    name = actual.name.removesuffix(".actual-tinyskia.png")
    if len(sys.argv) > 2 and name != sys.argv[2]:
        continue
    a = Image.open(actual).convert("RGBA")
    e = Image.open(d / f"{name}.expected.png").convert("RGBA")
    if a.size != e.size:
        print(name, "size", a.size, "expected", e.size)
        continue
    pa, pe = a.load(), e.load()
    bad = [
        (x, y)
        for y in range(a.height)
        for x in range(a.width)
        if max(abs(i - j) for i, j in zip(pa[x, y], pe[x, y])) > 2
    ]
    if not bad:
        print(name, "within 2 everywhere")
        continue
    xs, ys = [p[0] for p in bad], [p[1] for p in bad]
    print(f"{name}: {len(bad)} pixels in x {min(xs)}..{max(xs)}, y {min(ys)}..{max(ys)} of {a.size}")
    for p in bad[:: max(1, len(bad) // 8)][:8]:
        print("  ", p, "ours", pa[p], "expected", pe[p])
