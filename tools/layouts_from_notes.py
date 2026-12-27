"""Makes pad layouts from what Flashpoint's descriptions say about a game's keys.

    layouts_from_notes.py flashpoint.sqlite flashpoint_grabber.py layouts.txt [--write] [--show N]

Only clear statements count ("Z = jump", "Press X to shoot"). A game is left out
when it needs the mouse, is for two players, names a key for two things, or
gives no key that the usual controls lack. The games' names are the file names
that flashpoint_grabber.py gives them. --write replaces the generated part of
layouts.txt; what is above it is written by hand and goes first.
"""
import argparse, collections, importlib.util, random, re, sqlite3, sys
from pathlib import Path

MARK = "# ---- From the games' own descriptions, by tools/layouts_from_notes.py ----"
USUAL = {"Up": "Up", "Down": "Down", "Left": "Left", "Right": "Right", "A": "Space", "B": "Ctrl",
         "X": "Z", "Y": "X", "LB": "Shift", "RB": None, "Select": "Enter"}

KEY = r"""(?:the\s+)?(?:(?:"|'|\[|\(|<|“|‘)?(?:space\s*-?\s*bar|space|ctrl|control(?=\s*-?\s*(?:key|button)|[\"'\])>])|shift|enter|return|tab|up\ arrow|down\ arrow|(?-i:[A-Z])|(?<=["'\[(<“‘])[a-z])(?:"|'|\]|\)|>|”|’)?)(?:\s*-?\s*(?:key|button)\b)?"""
SEP = r"\s*(?:=|:|-+>?|–|—|\bis\b|\bto\b|\bfor\b|\bwill\b|\bmakes?\s+you\b)\s*"
ACTIONS = [  # What a button is for, by the first word that fits
    ("jump", r"(?:double[ -]?)?jump\w*|hop|flap"),
    ("attack", r"(?:attack|shoot|fire|punch|slash|hit|sword|swing|strike|stab|weapon attack|light attack|melee|gun)\w*"),
    ("second", r"(?:kick|heavy|strong|secondary|alt\w* fire|throw|toss|grenade|bomb|missile|rocket|drop|place)\w*"),
    ("special", r"(?:special|magic|spell|super|power|nitro|boost|turbo|ability|skill|transform)\w*"),
    ("use", r"(?:use|action|interact|talk|open|pick|grab|take|enter|examine|inspect|activate|search|speak|select|confirm)\b"),
    ("guard", r"(?:block|shield|defend|guard|duck|crouch|dodge|roll|slide|drift|brake|handbrake)\w*"),
    ("run", r"(?:run|dash|sprint|speed up)\w*"),
    ("switch", r"(?:switch|change|cycle|swap|reload|next|toggle weapon)\w*"),
]
OTHER = r"(?:pause|mute|music|sound|quality|menu|restart|reset|quit|exit|help|skip|toggle|save|load|zoom|map|inventory|start|begin|continue|retry|kill yourself|suicide|respawn)\w*"
MOVE = r"(?:move|walk|steer|run|navigate|control|drive|fly|aim|turn|go)\w*"
WANT = {"jump": ["A"], "attack": ["X"], "second": ["B", "Y"], "special": ["Y", "B"], "use": ["B", "Y", "A"],
        "guard": ["LB", "B"], "run": ["RB", "LB"], "switch": ["LB", "RB"]}
FLAGS = re.I | re.X

def key_name(text):
    t = re.sub(r"""["'\[\]()<>“”‘’]|\bthe\b|\b(?:key|button)\b""", "", text, flags=re.I).strip(" -").lower()
    t = re.sub(r"\s+", " ", t)
    if t.startswith("space"): return "Space"
    named = {"ctrl": "Ctrl", "control": "Ctrl", "shift": "Shift", "enter": "Enter", "return": "Enter", "tab": "Tab",
             "up arrow": "Up", "down arrow": "Down"}
    return named.get(t) or (t.upper() if len(t) == 1 else None)

def kind(action):
    action = action.strip().lower()
    action = re.sub(r"^(?:to|you|your|the|a|an|can|and)\s+", "", action)
    if re.match(OTHER, action) or re.search(r"\b(?:map|music|sounds?|songs?|menu|quality|level|screen)\b", action): return "other"
    for name, words in ACTIONS:
        if re.match(rf"(?:{words})\b", action, re.I): return name
    return None

def read(text):
    """The game's keys as {what for: key}, or why it is left out."""
    if re.search(r"\bmouse\b|\bclick|\bcursor\b", text, re.I): return "mouse"
    if re.search(r"\b(?:player\s*(?:2|two)|p2|2nd player|second player|(?:2|two)[ -]?players?|player\s*(?:1|one)|p1)\b", text, re.I):
        return "two players"
    found = []
    # Z = jump, Press X to shoot, (A) attack
    for m in re.finditer(rf"(?<![\w'’])({KEY})(?:\s*(?:/|\bor\b|,)\s*({KEY}))?({SEP})(?=([a-z][a-z' -]{{1,40}}))", text, FLAGS):
        found.append((m[1], m[4], bool(re.search(r"[=:>–—-]", m[3]))))
    # Jump: Z, Shoot with X
    for m in re.finditer(rf"(?:^|[\n.,;:|*•/(-])\s*([a-z][a-z ]{{2,24}}?)\s*(?:=|:|-+>?|–|—|\bwith\b)\s*({KEY})(?=\s*(?:$|[\n.,;|*•/)]|\bor\b))", text, FLAGS | re.M):
        found.append((m[2], m[1], False))
    keys, actions = {}, {}
    for k, action, listed in found:
        k, what = key_name(k), kind(action)
        # "A = light jab": a button for something, whatever it is.
        if not what and listed and not re.match(rf"(?:{MOVE}|(?:left|right|up|down)\b)", action, re.I): what = "more"
        if not k or not what: continue
        if k == "Down" or k == "Up" and what != "jump" or k == "Enter" and what == "use": continue
        if k in keys and "more" in (what, keys[k]): continue
        if keys.setdefault(k, what) != what: return "one key for two things"
        if what != "other": actions.setdefault(what, []).append(k)
    out = {what: list(dict.fromkeys(ks)) for what, ks in actions.items()}
    if not set(out) - {"more"}: return "nothing clear"
    arrows = re.search(r"\barrows?\b", text, re.I)
    wasd = re.search(r"\bW\s*,?\s*A\s*,?\s*S\s*,?\s*(?:and|&)?\s*D\b", text, re.I)
    if wasd and not arrows:
        out["move"] = ["wasd"]
    elif not arrows:
        return "no way to move"
    used = [k for ks in out.values() for k in ks]
    if used == ["Space"] and not (wasd and not arrows): return "the usual controls do"
    if wasd and not arrows and set(used) & set("WASD"): return "one key for two things"
    return out

def layout(found):
    """{button: key}, only what the usual controls do not have."""
    pads, spare = {}, []
    if "move" in found:
        pads.update(Up="W", Down="S", Left="A", Right="D")
    for what in WANT:
        # The first key that is said for it; others usually do the same.
        for n, k in enumerate(found.get(what, [])[:2]):
            free = [b for b in WANT[what] if b not in pads] if n == 0 else []
            if free: pads[free[0]] = k
            elif n == 0 or what in ("attack", "second", "special"): spare.append(k)
    for k in spare + found.get("more", []):
        free = [b for b in ("X", "B", "Y", "LB", "RB") if b not in pads]
        if free and k not in pads.values(): pads[free[0]] = k
    # Without a jump, A does the first thing.
    if "A" not in pads:
        for b in ("X", "B", "Y"):
            if b in pads:
                pads["A"] = pads[b]
                break
    # Many a start screen wants the space bar.
    if pads.get("A", "Space") != "Space" and "Space" not in pads.values():
        free = [b for b in ("B", "Y", "RB") if b not in pads]
        if free: pads[free[0]] = "Space"
    return pads

def plain(name):
    """As games.rs compares names."""
    name = re.sub(r"^(?:the|a) ", "", name.strip().lower())
    return "".join(c for c in name if c.isalnum())

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("db"); ap.add_argument("grabber"); ap.add_argument("layouts", type=Path)
    ap.add_argument("--write", action="store_true"); ap.add_argument("--show", type=int, default=0)
    a = ap.parse_args()
    spec = importlib.util.spec_from_file_location("grabber", a.grabber)
    grabber = importlib.util.module_from_spec(spec); spec.loader.exec_module(grabber)
    db = sqlite3.connect(f"file:{Path(a.db).as_posix()}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    rows = grabber.read_list(a.db)
    named = grabber.names(rows)
    text = {r["id"]: "\n".join(t for t in (r["originalDescription"], r["notes"]) if t)
            for r in db.execute("select id, originalDescription, notes from game")}
    by_hand = a.layouts.read_text(encoding="utf-8").split(MARK)[0]
    by_hand = tuple(plain(n) for l in by_hand.splitlines() if l.startswith("[") for n in l.strip("[]").split(","))
    same = collections.Counter(plain(Path(p).stem) for p in named.values())
    why, made, shown = collections.Counter(), {}, []
    for r in rows:
        name = Path(named[r["id"]]).stem
        t = text.get(r["id"], "")
        if r["library"] != "arcade" or not re.search(r"arrow|space|\bkeys?\b|controls?", t, re.I):
            why["says nothing"] += 1; continue
        found = read(t)
        if isinstance(found, str): why[found] += 1; continue
        pads = {b: k for b, k in layout(found).items() if USUAL[b] != k}
        if plain(name).startswith(by_hand): why["done by hand"] += 1; continue
        if same[plain(name)] > 1 or not plain(name): why["name not its own"] += 1; continue
        if not pads: why["the usual controls do"] += 1; continue
        made[name] = pads
        shown.append((name, pads, t))
    print(len(made), "layouts;", dict(why))
    random.seed(a.show)
    for name, pads, t in random.sample(shown, min(a.show, len(shown))):
        m = re.search(r"control|arrow|key|press", t, re.I); i = m.start() if m else 0
        print(f"\n[{name}] {pads}\n   ", re.sub(r"\s+", " ", t[max(0, i - 60): i + 420]))
    if a.write:
        head = a.layouts.read_text(encoding="utf-8").split(MARK)[0].rstrip("\n")
        out = [head, "", MARK, "# = is the movie's whole name.", ""]
        for name in sorted(made, key=str.lower):
            out.append(f"[={name}]"); out += [f"{b} = {k}" for b, k in made[name].items()]
            out.append("")
        a.layouts.write_text("\n".join(out), encoding="utf-8", newline="\n")

if __name__ == "__main__":
    main()
