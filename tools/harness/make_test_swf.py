"""Writes a tiny movie whose picture depends on everything a recording has to
bring back: random numbers, the timer, the clock and its time zone, the mouse
and a key.

usage: make_test_swf.py <out.swf>
"""
import struct
import sys


def bits(*fields):
    """(value, width) pairs packed into bytes, high bit first."""
    text = "".join(format(v & (1 << w) - 1, f"0{w}b") for v, w in fields if w)
    text += "0" * (-len(text) % 8)
    return bytes(int(text[i:i + 8], 2) for i in range(0, len(text), 8))


def rect(w, h):
    return bits((16, 5), (0, 16), (w, 16), (0, 16), (h, 16))


def tag(code, body=b""):
    if len(body) < 63:
        return struct.pack("<H", code << 6 | len(body)) + body
    return struct.pack("<HI", code << 6 | 63, len(body)) + body


def push(*values):
    body = b""
    for v in values:
        body += b"\x00" + v.encode() + b"\0" if isinstance(v, str) else b"\x07" + struct.pack("<i", v)
    return b"\x96" + struct.pack("<H", len(body)) + body


RANDOM, TIMER, MODULO, ADD, MULTIPLY = b"\x30", b"\x34", b"\x3f", b"\x47", b"\x0c"
GET, NEW, CALL, SET_PROPERTY, GET_PROPERTY = b"\x1c", b"\x40", b"\x52", b"\x23", b"\x22"
X, Y, X_SCALE, ROTATION, X_MOUSE = 0, 1, 2, 10, 20


def set_property(name, index, value):
    return push(name, index) + value + SET_PROPERTY


enter_is_down = push(13, 1, "Key") + GET + push("isDown") + CALL
hours = push(0, 0, "Date") + NEW + push("getHours") + CALL
actions = (
    set_property("a", X, push(500) + RANDOM)
    + set_property("a", Y, TIMER + push(20) + b"\x0d" + b"\x18" + push(300) + MODULO)
    + set_property("b", X, push("", X_MOUSE) + GET_PROPERTY)
    + set_property("b", ROTATION, enter_is_down + push(45) + MULTIPLY)
    + set_property("b", X_SCALE, hours + push(10) + MULTIPLY + push(40) + ADD)
    + b"\0")


def square(ident, rgb, size):
    """One filled square around its middle."""
    h = size // 2
    edges = bits((0, 1), (0b00101, 5), (15, 5), (-h, 15), (-h, 15), (1, 1),
                 *[f for vertical, d in ((0, size), (1, size), (0, -size), (1, -size))
                   for f in ((1, 1), (1, 1), (13, 4), (0, 1), (vertical, 1), (d, 15))],
                 (0, 6))
    return tag(2, struct.pack("<H", ident) + bits((15, 5), (-h, 15), (h, 15), (-h, 15), (h, 15))
               + b"\x01\x00" + bytes(rgb) + b"\x00" + b"\x10" + edges)


def place(depth, ident, name):
    # Buttons and shapes have no properties, so each square sits in a clip.
    return tag(26, bytes([0x26]) + struct.pack("<HH", depth, ident) + b"\x00" + name + b"\0")


def clip(ident, shape):
    return tag(39, struct.pack("<HH", ident, 1) + tag(26, b"\x06" + struct.pack("<HH", 1, shape) + b"\x00")
               + tag(1) + tag(0))


frame = tag(12, actions) + tag(1)
body = (rect(550 * 20, 400 * 20) + struct.pack("<HH", 30 * 256, 2)
        + tag(9, bytes((20, 40, 80)))
        + square(1, (255, 80, 40), 1600) + clip(2, 1) + square(3, (90, 230, 120), 2400) + clip(4, 3)
        + place(1, 2, b"a") + place(2, 4, b"b") + frame + frame + tag(0))
with open(sys.argv[1], "wb") as out:
    out.write(b"FWS\x07" + struct.pack("<I", 8 + len(body)) + body)
