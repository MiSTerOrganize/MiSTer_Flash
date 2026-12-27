#!/usr/bin/env python3
"""to_video.py capture.fcap out.mp4 [first second] [last second]

Turns a flashcap recording into a video: 60 pictures a second, the picture at
the shape it has on a TV, and the core's own sound. Needs ffmpeg.
"""
import struct
import subprocess
import sys
import tempfile

RATE, FPS, W, H = 32070, 60, 512, 224
data = memoryview(open(sys.argv[1], "rb").read())
assert data[:4] == b"FCAP"
first = float(sys.argv[3]) if len(sys.argv) > 3 else 0.0
last = float(sys.argv[4]) if len(sys.argv) > 4 else 1e9

pictures, sound, zero, at = [], [], None, 4
while at + 9 <= len(data):
    kind = data[at:at + 1].tobytes()
    when, n = struct.unpack_from("<II", data, at + 1)
    size = n if kind == b"V" else n * 4
    zero = when if zero is None else zero
    (pictures if kind == b"V" else sound).append((when - zero, data[at + 9:at + 9 + size]))
    at += 9 + size

total = max(t + len(d) // 4 for t, d in sound)
pcm = bytearray(total * 4)
for t, d in sound:
    if t >= 0:
        pcm[t * 4:t * 4 + len(d)] = d
start, stop = int(first * RATE), min(int(last * RATE), total)
wav = tempfile.NamedTemporaryFile(suffix=".pcm")
wav.write(pcm[start * 4:stop * 4])
wav.flush()

# 512 wide pixels show 293 square ones' worth of stage beside 224 lines.
ff = subprocess.Popen(["ffmpeg", "-y", "-loglevel", "error",
    "-f", "rawvideo", "-pix_fmt", "rgb0", "-s", f"{W}x{H}", "-r", str(FPS), "-i", "-",
    "-f", "s16le", "-ar", str(RATE), "-ac", "2", "-i", wav.name,
    "-vf", "scale=2048:1120:flags=neighbor,scale=1412:1080:flags=area,setsar=1",
    "-c:v", "libx264", "-preset", "slow", "-crf", "20", "-pix_fmt", "yuv420p",
    "-c:a", "aac", "-b:a", "160k", "-ar", "48000", "-movflags", "+faststart", "-shortest", sys.argv[2]],
    stdin=subprocess.PIPE)
frame, i = bytearray(W * H * 4), 0
for k in range(int((stop - start) * FPS / RATE)):
    t = start + k * RATE / FPS
    while i < len(pictures) and pictures[i][0] <= t:
        d, a, p = pictures[i][1], 0, 0
        while a < len(d):
            word, = struct.unpack_from("<I", d, a)
            what, count, a = word >> 30, word & 0x3FFFFFFF, a + 4
            if what == 1:
                frame[p * 4:(p + count) * 4] = d[a:a + count * 4]
                a += count * 4
            elif what == 2:
                frame[p * 4:(p + count) * 4] = bytes(d[a:a + 4]) * count
                a += 4
            p += count
        i += 1
    ff.stdin.write(frame)
ff.stdin.close()
print("pictures", len(pictures), "seconds", round((stop - start) / RATE, 1), "ffmpeg", ff.wait())
