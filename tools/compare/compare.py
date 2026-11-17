"""Compare swf2png output with Ruffle's reference images, using Ruffle's own
pass rules.

usage:
  compare.py jobs  <corpus_dir>              -> writes <corpus_dir>/jobs.txt
  compare.py score <corpus_dir> <render_dir> -> prints a table, writes diff PNGs

Corpus layout: <corpus>/<test>/{test.swf, <name>.expected.png, test.toml}, as
in Ruffle's tests/tests/swfs. jobs.txt lines are "<test> <width> <height>
<frames>"; run_corpus.sh renders every frame, and each reference is compared
with the frame its comparison's `trigger` names (default: the last frame).

The rule is Ruffle's (tests/framework/src/runner/image_test.rs): for each
check, count RGBA channel values that differ by more than `tolerance`; the
check passes when that count is at most `max_outliers`. Ruffle's references
come from its GPU renderer, so a pass means "as close as Ruffle requires of
itself".
"""

import sys
import tomllib
from pathlib import Path

from PIL import Image, ImageChops


def load_toml(test: Path) -> dict:
    p = test / "test.toml"
    return tomllib.loads(p.read_text(encoding="utf-8")) if p.exists() else {}


def comparisons(test: Path, cfg: dict) -> list[tuple[str, int, list[tuple[int, int]]]]:
    """[(name, frame, [(tolerance, max_outliers), ...])] for references present."""
    num_frames = int(cfg.get("num_frames", 1))
    out = []
    for name, c in cfg.get("image_comparisons", {}).items():
        if not (test / f"{name}.expected.png").exists():
            continue
        trigger = c.get("trigger", "last_frame")
        frame = trigger if isinstance(trigger, int) else num_frames
        if "checks" in c:
            checks = [(int(k.get("tolerance", 0)), int(k.get("max_outliers", 0))) for k in c["checks"]]
        else:
            checks = [(int(c.get("tolerance", 0)), int(c.get("max_outliers", 0)))]
        out.append((name, frame, checks))
    return out


def jobs(corpus: Path) -> None:
    lines = []
    for test in sorted(p for p in corpus.iterdir() if p.is_dir()):
        if not (test / "test.swf").exists():
            continue
        cfg = load_toml(test)
        comps = comparisons(test, cfg)
        if not comps:
            continue
        w, h = Image.open(test / f"{comps[0][0]}.expected.png").size
        frames = max(int(cfg.get("num_frames", 1)), max(f for _, f, _ in comps))
        lines.append(f"{test.name} {w} {h} {frames}")
    (corpus / "jobs.txt").write_text("\n".join(lines) + "\n", encoding="ascii", newline="\n")
    print(f"{len(lines)} jobs")


def score(corpus: Path, renders: Path) -> None:
    print(f"{'test / reference':48} {'frame':>5} {'differ%':>8}  result")
    passed = total = 0
    for test in sorted(p for p in corpus.iterdir() if p.is_dir()):
        for name, frame, checks in comparisons(test, load_toml(test)):
            total += 1
            label = f"{test.name} {name}"
            ours_png = renders / test.name / f"frame_{frame:04}.png"
            if not ours_png.exists():
                print(f"{label:48} {frame:5} {'-':>8}  NO OUTPUT")
                continue
            ours = Image.open(ours_png).convert("RGBA")
            ref = Image.open(test / f"{name}.expected.png").convert("RGBA")
            if ours.size != ref.size:
                print(f"{label:48} {frame:5} {'-':>8}  size {ours.size} vs {ref.size}")
                continue
            diff = ImageChops.difference(ours, ref)
            chans = diff.tobytes()
            results = []
            for tol, max_out in checks:
                outliers = sum(1 for v in chans if v > tol)
                results.append((tol, max_out, outliers, outliers <= max_out))
            px = list(diff.get_flattened_data())
            pct = 100.0 * sum(1 for p in px if max(p) > 1) / len(px)
            ok = all(r[3] for r in results)
            passed += ok
            detail = ", ".join(f"tol {t}: {o}/{m}" for t, m, o, _ in results)
            print(f"{label:48} {frame:5} {pct:8.2f}  {'PASS' if ok else 'FAIL'}  ({detail})")
            # Side-by-side on black: reference | ours | difference x4.
            bg = Image.new("RGBA", ref.size, (0, 0, 0, 255))
            a = Image.alpha_composite(bg, ours).convert("RGB")
            b = Image.alpha_composite(bg, ref).convert("RGB")
            side = Image.new("RGB", (ref.size[0] * 3, ref.size[1]))
            side.paste(b, (0, 0))
            side.paste(a, (ref.size[0], 0))
            side.paste(ImageChops.difference(a, b).point(lambda v: min(255, v * 4)), (ref.size[0] * 2, 0))
            side.save(renders / f"{test.name}.{name}.compare.png")
    print(f"\n{passed} of {total} references pass Ruffle's own thresholds")


if __name__ == "__main__":
    if len(sys.argv) >= 3 and sys.argv[1] == "jobs":
        jobs(Path(sys.argv[2]))
    elif len(sys.argv) >= 4 and sys.argv[1] == "score":
        score(Path(sys.argv[2]), Path(sys.argv[3]))
    else:
        print(__doc__)
        sys.exit(2)
