"""Runs the whole player on a PC against a pretend FPGA and checks what it does.

usage: test_player.py <Flash binary> <a movie.swf> <empty work folder> [strict]

strict is for the movie of make_test_swf.py: it also requires that a recording
with a changed start time does NOT match, so the comparison is known to work.

The main check is the recorder's: play with random input and uneven timing,
record it, replay it with even timing on a "different MiSTer" (no saves, other
settings, other time zone), and require the same pictures and sound position.
"""
import os
import random
import shutil
import struct
import subprocess
import sys
import zipfile
import zlib
from pathlib import Path

binary, movie, work = (Path(a).resolve() for a in sys.argv[1:4])
fails = 0


def check(what, ok, more=""):
    global fails
    fails += not ok
    print(("ok    " if ok else "FAIL  ") + what, more if not ok else "")


class Card:
    """One pretend MiSTer: an SD card and /tmp."""
    def __init__(self, name, zone="UTC"):
        self.root, self.tmp, self.out = (work / name / d for d in ("fat", "tmp", "out"))
        for d in (self.root / "config", self.root / "games/Flash", self.tmp, self.out):
            d.mkdir(parents=True)
        self.zone = zone

    def pick(self, path):
        shutil.copy(path, self.root / "games/Flash" / path.name)
        (self.root / "config/Flash.s0").write_bytes(f"games/Flash/{path.name}".encode().ljust(1024, b"\0"))

    def run(self, script, want=0):
        text = self.tmp / "script"
        text.write_text("\n".join(script))
        env = dict(os.environ, FLASH_FAKE=str(text), FLASH_OUT=str(self.out), FLASH_ROOT=str(self.root),
                   FLASH_TMP=str(self.tmp), TZ=self.zone)
        p = subprocess.run([binary], env=env, capture_output=True, text=True, timeout=300)
        if p.returncode != want:
            print(p.stderr[-1500:])
        check(f"exit code {want}", p.returncode == want, p.returncode)
        return p.stderr

    def shot(self, name):
        return (self.out / f"{name}.png").read_bytes()

    def trace(self):
        return dict(l.split() for l in (self.out / "trace").read_text().splitlines())

    def markers(self):
        return {p.name: p.read_text() for p in self.tmp.glob("flash_*") if p.name != "flash_last"}

    def handler(self):
        for name in ("flash_reset_marker", "flash_hotswap_marker"):
            (self.tmp / name).unlink(missing_ok=True)


def tap(at, button):
    return [f"{at} + {button}", f"{at + 3} - {button}"]


def presses(at, *buttons):
    lines = []
    for b in buttons:
        lines += tap(at, b)
        at += 8
    return lines, at


def play_input(seed, start, end, lag):
    """Random pads, mouse and keys, everything let go of at the end."""
    r = random.Random(seed)
    lines, held = [], set()
    for at in range(start, end):
        if r.random() < 0.10:
            b = r.choice(["Up", "Down", "Left", "Right", "A", "B", "X", "Y", "2A", "2Up"])
            lines.append(f"{at} {'-' if b in held else '+'} {b}")
            held ^= {b}
        if r.random() < 0.3:
            lines.append(f"{at} mouse {r.randint(-30, 30)} {r.randint(-20, 20)}")
        if r.random() < 0.08:
            lines += [f"{at} click 1", f"{at + 1} click 0"]
        if r.random() < 0.03:
            lines += [f"{at} key 1C", f"{at + 2} key -1C"]
        if lag and r.random() < 0.05:
            lines.append(f"{at} lag {r.randint(2, 5)}")
    return lines + [f"{end + 5} - {b}" for b in held]


def by_time(lines):
    return sorted(lines, key=lambda l: int(l.split()[0]))


def recorded_steps(data):
    """The step count, from the end of the recording's body."""
    body = zlib.decompress(data[22:], -15)
    at = 0

    def text():
        nonlocal at
        n, = struct.unpack_from("<I", body, at)
        at += 4 + n
    text(), text()
    at += 8 + 4 + 4 + 1
    text()
    n, = struct.unpack_from("<I", body, at)
    at += 4
    for _ in range(n):
        text(), text()
    return struct.unpack_from("<I", body, at)[0]


shutil.rmtree(work, ignore_errors=True)

print("nothing picked")
a = Card("a", "America/New_York")
a.run(["10 shot idle", "11 end"])

print("the list of games")
l = Card("l")
(l.root / "games/Flash/Games/T").mkdir(parents=True)
with zipfile.ZipFile(l.root / "games/Flash/Games/T/Test Game.zip", "w") as z:
    z.write(movie, "content/a.com/x/movie.swf")
    z.writestr("content/a.com/data.txt", "x")
    z.comment = b"http://a.com/x/movie.swf"
menu, at = presses(20, "A", "A", "A")
l.run(["15 shot top"] + by_time(menu) + [f"{at + 60} end"])
picked = (l.root / "config/Flash.s0").read_bytes()
check("a ZIP starts with one press", picked.rstrip(b"\0") == b"games/Flash/Games/T/Test Game.zip" and len(picked) == 1024
      and "flash_hotswap_marker" in l.markers(), (picked[:60], l.markers()))
l.handler()
menu, at = presses(40, "Pause", "Down", "A")
log = l.run(by_time(menu) + [f"{at + 5} shot list", f"{at + 10} + X", f"{at + 12} - X", f"{at + 20} end"])
check("its movie plays", "playing Test Game (http://a.com/x/movie.swf)" in log, log[-500:])
back, at = presses(at + 5, "X", "X", "X", "Pause")
log = l.run(by_time(menu + back) + [f"{at + 60} end"])
check("and goes on after the list is closed", int(max(l.trace(), key=int)) > 60 and "flash_hotswap_marker" not in l.markers(), log[-500:])
l.handler()
menu, at = presses(40, "Pause", "Up", "A")
l.run(by_time(menu) + [f"{at + 20} end"])
menu, at = presses(20, "A")
l.run(["15 shot again"] + by_time(menu) + [f"{at + 60} end"])
check("after Quit the list opens at the last game", (l.root / "config/Flash.s0").read_bytes() == picked)

print("record")
a.pick(movie)
menu, at = presses(30, "Pause", "Down", "Down", "Down", "A", "Right", "Right", "Down", "A")
a.run(by_time(menu) + [f"{at + 20} end"])
marks = a.markers()
check("asks for a recording in slot 3", marks.get("flash_recmode") == "REC" and marks.get("flash_recslot") == "3", marks)
check("keeps the movie", "flash_reset_marker" in marks)
a.handler()
lines = play_input(5, 20, 420, lag=True)
# A pause in the middle must leave no trace.
mid, _ = presses(200, "Pause", "Down", "Up", "Pause")
lines = [l for l in lines if not 195 <= int(l.split()[0]) < 235] + mid
stop, at = presses(500, "Pause", "Down", "Down", "Down", "A", "A")
log = a.run(by_time(lines + stop) + [f"{at + 30} shot after", f"{at + 31} end"])
recorded = a.trace()
take = a.root / "replays/Flash" / f"{movie.stem}_3.inp"
check("a recording was written", take.exists(), log[-600:])

print("replay on another MiSTer")
b = Card("b", "Asia/Tokyo")
b.pick(movie)
(b.root / "config/flash_player.cfg").write_text("volume=50\nquality=0\n")
menu, at = presses(30, "Pause", "Down", "Down", "Down", "A", "Down", "Down", "A")
log = b.run(by_time(menu) + [f"{at} end"])
check("says there is no recording", "No recording for this game" in log)
(b.root / "replays/Flash").mkdir(parents=True)
shutil.copy(take, b.root / "replays/Flash")
log = b.run(by_time(menu) + [f"{at} end"])
check("says the slot is empty", "Slot 1 is empty" in log)
menu, at = presses(30, "Pause", "Down", "Down", "Down", "A", "Right", "Right", "Down", "Down", "A")
b.run(by_time(menu) + [f"{at} end"])
check("asks for slot 3", b.markers().get("flash_recslot") == "3" and b.markers().get("flash_recmode") == "PLAY")
b.handler()
data = take.read_bytes()
log = b.run(["1100 end"])
check("the replay ran to its end", "Replay over" in log, log[-600:])
steps = recorded_steps(data)
one, two = recorded, b.trace()
both = [n for n in one if n in two and int(n) <= steps]
wrong = [n for n in both if one[n] != two[n]]
print(f"      {steps} steps recorded, {len(both)} pictures compared, {len({one[n] for n in both})} different ones")
check("every picture is the same", len(both) > steps * 0.6 and not wrong, f"first wrong at step {wrong[:1]}, {len(wrong)} in all")
if "strict" in sys.argv:
    check("many different pictures", len({one[n] for n in both}) > 100)
    body = bytearray(zlib.decompress(data[22:], -15))
    at = 0
    for _ in range(2):
        at += 4 + struct.unpack_from("<I", body, at)[0]
    start, = struct.unpack_from("<Q", body, at)
    struct.pack_into("<Q", body, at, start + 1000)
    pack = zlib.compressobj(9, zlib.DEFLATED, -15)
    packed = pack.compress(bytes(body)) + pack.flush()
    (b.root / "replays/Flash" / take.name).write_bytes(
        data[:14] + struct.pack("<II", len(packed), zlib.crc32(packed)) + packed)
    (b.tmp / "flash_recmode").write_text("PLAY")
    (b.tmp / "flash_recslot").write_text("3")
    log = b.run(["1100 end"])
    other = b.trace()
    changed = sum(one[n] != other.get(n) for n in both)
    check("a changed start time shows", "Replay over" in log and changed > steps * 0.3, (changed, log[-500:]))
    shutil.copy(take, b.root / "replays/Flash")
check("no save data written by the replay", not list((b.root / "saves").rglob("*.sol")) if (b.root / "saves").exists() else True)

print("taking over")
for name in ("flash_recmode", "flash_recslot"):
    (b.tmp / name).write_text({"flash_recmode": "PLAY", "flash_recslot": "3"}[name])
log = b.run(["60 + A", "70 end"])
check("a new press takes over", "Took over" in log)
for name in ("flash_recmode", "flash_recslot"):
    (b.tmp / name).write_text({"flash_recmode": "PLAY", "flash_recslot": "3"}[name])
log = b.run(["60 quick A", "70 end"])
check("so does a tap between two reads", "Took over" in log)
for name in ("flash_recmode", "flash_recslot"):
    (b.tmp / name).write_text({"flash_recmode": "PLAY", "flash_recslot": "3"}[name])
log = b.run(["1 + A", "70 end"])
check("a button already held does not", "Took over" not in log, log[-400:])

print("wrong and broken recordings")
other = work / "other.swf"
swf = bytearray(movie.read_bytes())
other.write_bytes(swf + b"\0")
c = Card("c")
c.pick(other)
(c.root / "replays/Flash").mkdir(parents=True)
for blob, text in ((data, "Needs "), (data[:-9], "truncated"), (data[:200] + b"x" + data[201:], "damaged"),
                   (b"MREC" + data, "not a valid")):
    (c.root / "replays/Flash/other_1.inp").write_bytes(blob)
    (c.tmp / "flash_recmode").write_text("PLAY")
    (c.tmp / "flash_recslot").write_text("1")
    log = c.run(["20 end"])
    check(f"refused: {text}", text in log, log[-300:])

print("quit, reset and bad files")
a.handler()
menu, at = presses(30, "Pause", "Up", "Up", "A")
a.run(by_time(menu) + [f"{at} end"])
check("reset keeps the movie", "flash_reset_marker" in a.markers() and (a.root / "config/Flash.s0").exists())
a.handler()
menu, at = presses(30, "Pause", "Up", "A")
a.run(by_time(menu) + [f"{at} end"])
check("quit forgets it", not a.markers() and not (a.root / "config/Flash.s0").exists(), a.markers())
bad = work / "bad.swf"
bad.write_bytes(b"FWS\x09" + struct.pack("<I", 60) + bytes(20))
c.pick(bad)
c.run(["30 shot bad", "31 end"])
bad = work / "bad.zip"
bad.write_bytes(b"PK\x03\x04 no")
c.pick(bad)
log = c.run(["30 shot badzip", "31 end"])

print("controls")
d = Card("d")
d.pick(movie)
own, old = d.root / f"config/Flash/{movie.stem}.txt", d.root / f"saves/Flash/{movie.stem}/controls.txt"
old.parent.mkdir(parents=True)
old.write_text("1 A = Ctrl\n1 B = Q\n2 Select = Tab\nStick pointer = Slow\n")
d.run(["10 end"])
lines = lambda: [l for l in own.read_text().splitlines() if not l.startswith("#")]
check("an older file is moved", lines() == ["A = Q", "Stick pointer = Slow"] and not old.exists())
own.write_bytes(b"# mine\r\nA = Q\r\nB on frame 3 = Click 10 20\r\n")
# Options, Controls, down to the button called A, one key on; then Reset, which restarts.
menu, at = presses(30, "Pause", "Down", "Down", "A", "Down", "Down", "Down", "A", *["Down"] * 5, "Right", "X", "X", "Down", "Down", "A")
d.run(by_time(menu) + [f"{at} end"])
check("the menu writes the file", lines() == ["B on frame 3 = Click 10 20", "A = R"], own.read_text())
check("a reset keeps it", "flash_reset_marker" in d.markers() and own.read_text().startswith("# mine\n"))
d.handler()
(d.root / "config/Flash/layouts.txt").write_text(f"[{movie.stem}]\nA = Up\nX = Nonsense\n")
log = d.run(["10 end"])
check("a mistake in a file is named", "not understood: X = Nonsense" in log, log[-400:])
own.unlink()
menu, at = presses(30, "Pause", "Down", "Down", "A", "Down", "Down", "Down", "A", *["Down"] * 5, "Right")
undo, at = presses(at, "Left", "Down", "Down", "Right", "Pause")
d.run(by_time(menu + undo) + [f"{at} end"])
check("only what differs from the layout is written", lines() == ["X = 0"], own.read_text())
menu, at = presses(30, "Pause", "Down", "Down", "A", "Down", "Down", "Down", "A", "Up", "Up", "A", "Pause")
d.run(by_time(menu) + [f"{at} end"])
check("back to the default removes it", not own.exists() and not list(own.parent.glob("*.new")))

print("sound")
sound = (a.out / "sound.raw").read_bytes()
check("sound came out", len(sound) > 1000)
print("FAILED" if fails else "ALL PASS", fails or "")
sys.exit(bool(fails))
