"""Plays movies in the real player with random input and no FPGA, to see that they
run and what they cost. Works on a PC and on the MiSTer.
usage: play.py <Flash program> <work folder> <movie>... [--seed N] [--seconds N] [--profile MS] [--shots N]
"""
import os
import random
import shutil
import subprocess
import sys
from pathlib import Path

opts = {"--seed": 3, "--seconds": 50, "--profile": None, "--shots": 0}
files = []
args = iter(sys.argv[1:])
for a in args:
    if a in opts:
        opts[a] = int(next(args))
    else:
        files.append(Path(a).resolve())
program, work, movies = files[0], files[1], files[2:]
BUTTONS = ["Left", "Right", "Right", "Up", "Down", "A", "B", "X", "Y", "Select"]


def script(seed, pictures, shots):
    r = random.Random(seed)
    lines, at = [], 60
    while at < pictures:
        what = r.randrange(3)
        if what == 0:
            lines.append((at, f"mouse {r.randint(-120, 120)} {r.randint(-90, 90)}"))
        elif what == 1:
            lines += [(at, "click 1"), (at + 5, "click 0")]
        else:
            b = r.choice(BUTTONS)
            lines += [(at, f"+ {b}"), (at + r.randint(4, 40), f"- {b}")]
        at += r.randint(6, 18)
    for n in range(shots):
        lines.append((pictures * (n + 1) // shots - 2, f"shot s{n:02}"))
    lines.append((pictures, "end"))
    return "\n".join(f"{a} {t}" for a, t in sorted(lines, key=lambda l: l[0])) + "\n"


for movie in movies:
    here = work / movie.stem
    shutil.rmtree(here, ignore_errors=True)
    for d in ("root/config", "root/games/Flash", "tmp", "out"):
        (here / d).mkdir(parents=True)
    shutil.copy(movie, here / "root/games/Flash")
    (here / "root/config/Flash.s0").write_text(f"games/Flash/{movie.name}")
    (here / "script").write_text(script(opts["--seed"], opts["--seconds"] * 60, opts["--shots"]))
    env = dict(os.environ, FLASH_FAKE=str(here / "script"), FLASH_OUT=str(here / "out"),
               FLASH_ROOT=str(here / "root"), FLASH_TMP=str(here / "tmp"),
               FLASH_START="1800000000")
    if opts["--profile"] is not None:
        env["FLASH_PROFILE"] = f"{here / 'out/profile'},{opts['--profile']}"
    with open(here / "log", "w") as log:
        try:
            code = subprocess.run([program], env=env, stdout=log, stderr=log, timeout=600).returncode
        except subprocess.TimeoutExpired:
            code = "too slow"
    (here / "root/games/Flash" / movie.name).unlink()
    text = (here / "log").read_text(errors="replace").splitlines()
    good = [l for l in text if "ms" in l and ("+" in l) and "INFO" not in l][-2:]
    print(f"{movie.stem}: exit {code}\n   " + "\n   ".join(good or text[-3:]), flush=True)
