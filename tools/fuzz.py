#!/usr/bin/env python3
"""Fuzzer for the `cir` engine.

Generates random CIR files (structured + garbage), runs `cir check` and
`cir draw` on them, and flags panics, timeouts and unexpected exit codes.

Usage: fuzz.py <cir-binary> [iterations] [seed]
Exits 1 on any crash, panic or timeout.
"""
import os
import random
import subprocess
import sys
import tempfile

TYPES = ["resistor", "capacitor", "capacitor_pol", "inductor", "diode", "led",
         "zener", "npn", "pnp", "nmos", "pmos", "opamp", "battery", "vsource",
         "isource", "switch", "lamp", "fuse", "potentiometer", "crystal",
         "transformer", "chip555", "spdt", "photodiode", "speaker", "motor",
         "pushbutton", "antenna", "signal_ground", "schottky", "ldr",
         "thermistor"]
PINS = {"npn": ["B", "C", "E"], "pnp": ["B", "C", "E"], "nmos": ["G", "D", "S"],
        "pmos": ["G", "D", "S"], "opamp": ["+", "-", "out"], "diode": ["A", "K"],
        "led": ["A", "K"], "zener": ["A", "K"], "transformer": ["p1", "p2", "s1", "s2"],
        "chip555": ["VCC", "GND", "DIS", "TRG", "THR", "CTL", "OUT", "RST"],
        "spdt": ["COM", "A", "B"], "potentiometer": ["1", "2", "3"],
        "photodiode": ["A", "K"], "speaker": ["1", "2"], "motor": ["1", "2"],
        "pushbutton": ["1", "2"], "signal_ground": ["1"], "antenna": ["1"],
        "schottky": ["A", "K"], "ldr": ["1", "2"], "thermistor": ["1", "2"]}
VALUES = ["10k", "4.7uF", "\"100n 10%\"", "12V", "2N2222", "1k", "100n", ""]
WORDS = ["net", "connect", "place", "orient", "mark", "flow", "emph", "rail",
         "theme", "note", "circuit", "as", "at", "left", "right", "above",
         "below", "auto", "h", "v", "0", "45", "90", "180", "270", "315",
         "reverse", "ground", "power", "plain", "light", "dark", "gnd", "vcc",
         "out", "1", "2", "-1", "99999", "a.b", "R1.1", "X", "1k", "value=",
         "note=", "foo=bar", "\"unterminated", "#", "//", ":"]


def rand_part(rng, i):
    ty = rng.choice(TYPES)
    ref = f"{ty[:2].upper()}{i}"
    val = rng.choice(VALUES)
    return f"{ty} {ref} {val}".strip()


def rand_net(rng, refs):
    pins = []
    for _ in range(rng.randint(1, 4)):
        r = rng.choice(refs)
        p = rng.choice(PINS.get(r[0].lower(), ["1", "2"]))
        if rng.random() < 0.15:
            p = rng.choice(["9", "x", "", "A"])
        pins.append(f"{r}.{p}")
    name = rng.choice(["out", "gnd", "vcc", "n1", "sig", "0", "+5V"])
    if rng.random() < 0.2:
        return f"net {name}: " + " ".join(pins) + " as " + rng.choice(["ground", "power", "plain"])
    return f"net {name}: " + " ".join(pins)


def gen_structured(rng):
    lines = []
    n = rng.randint(1, 8)
    parts = []
    for i in range(1, n + 1):
        ty = rng.choice(TYPES)
        ref = f"{ty[:2].upper()}{i}"
        parts.append((ty, ref))
        lines.append(rand_part(rng, i))
    refs = [p[1] for p in parts]
    for _ in range(rng.randint(1, 6)):
        lines.append(rand_net(rng, refs))
    net_names = sorted({l.split(":")[0].split()[1] for l in lines if l.startswith("net ")})
    for _ in range(rng.randint(0, 4)):
        r = rng.choice(refs)
        k = rng.random()
        if k < 0.3:
            lines.append(f"place {r} {rng.choice(['left','right','above','below'])} {rng.choice(refs)}")
        elif k < 0.5:
            lines.append(f"place {r} at {rng.randint(-5,5)} {rng.randint(-5,5)}")
        elif k < 0.7:
            lines.append(f"orient {r} {rng.choice(['auto','h','v','0','45','90','135','180','225','270','315'])}")
        elif k < 0.85:
            lines.append(f"mark {rng.choice(['out','gnd','n1'])} \"t\" at {r}.1")
        else:
            lines.append(rng.choice(["flow out", "emph out", "rail gnd plain",
                                      f"note {r} \"n\"", "theme dark", "theme light"]))
    if rng.random() < 0.3:
        lines.insert(0, 'circuit "fuzz"')
    return "\n".join(lines) + "\n"


def gen_valid(rng):
    """A structurally valid circuit: every pin exists, every net has parts.

    This is the mode that actually exercises the layout scheduler (A*
    routing, packing, label collision passes) instead of the parser.
    """
    lines = []
    n = rng.randint(2, 14)
    parts = []   # (type, ref)
    for i in range(1, n + 1):
        ty = rng.choice(TYPES)
        ref = f"P{i}"
        parts.append((ty, ref))
        lines.append(f"{ty} {ref} {rng.choice(VALUES)}".strip())
    refs = [p[1] for p in parts]
    types = {p[1]: p[0] for p in parts}
    used = set()
    for _ in range(rng.randint(1, n)):
        name = rng.choice(["out", "gnd", "vcc", "sig", "n1", "n2", "mid", "0"])
        pins = []
        for _ in range(rng.randint(1, 4)):
            r = rng.choice(refs)
            plist = PINS.get(types[r].lower(), ["1", "2"])
            cand = [f"{r}.{p}" for p in plist if f"{r}.{p}" not in used]
            if not cand:
                continue
            pick = rng.choice(cand)
            used.add(pick)
            pins.append(pick)
        if pins:
            lines.append(f"net {name}: " + " ".join(pins))
    net_names = sorted({l.split(":")[0].split()[1] for l in lines if l.startswith("net ")})
    for _ in range(rng.randint(0, 4)):
        r = rng.choice(refs)
        k = rng.random()
        if k < 0.3:
            lines.append(f"place {r} {rng.choice(['left','right','above','below'])} {rng.choice(refs)}")
        elif k < 0.5:
            lines.append(f"place {r} at {rng.randint(0,6)} {rng.randint(0,6)}")
        elif k < 0.7:
            lines.append(f"orient {r} {rng.choice(['auto','h','v','0','45','90','180','270'])}")
        elif k < 0.85:
            lines.append(f"mark {net_names[0]} \"t{r}\" at {r}.{rng.choice(PINS.get(types[r].lower(), ['1']))}")
        else:
            lines.append(rng.choice([f"flow {net_names[0]}",
                                      f"emph {net_names[0]}",
                                      f"rail {net_names[0]} {rng.choice(['ground','power','plain'])}"]))
    if rng.random() < 0.4:
        lines.insert(0, 'circuit "fuzz valid"')
    return "\n".join(lines) + "\n"


def gen_garbage(rng, corpus):
    k = rng.random()
    if k < 0.3 and corpus:
        s = rng.choice(corpus)
        i = rng.randrange(len(s))
        return s[:i] + rng.choice(WORDS) + s[i + 1:]
    if k < 0.6:
        return " ".join(rng.choice(WORDS) for _ in range(rng.randint(1, 30))) + "\n"
    if k < 0.8:
        return "".join(chr(rng.randrange(1, 0x2fff)) for _ in range(rng.randint(1, 200)))
    return "\n".join(rng.choice(WORDS) for _ in range(rng.randint(1, 40)))


def main():
    binary = sys.argv[1] if len(sys.argv) > 1 else "./target/release/cir"
    iters = int(sys.argv[2]) if len(sys.argv) > 2 else 400
    seed = int(sys.argv[3]) if len(sys.argv) > 3 else 11
    rng = random.Random(seed)
    corpus = []
    for f in sorted(os.listdir("examples")) if os.path.isdir("examples") else []:
        if f.endswith(".cir"):
            corpus.append(open(os.path.join("examples", f)).read())
    crashes = 0
    timeouts = 0
    for i in range(iters):
        mode = i % 3
        if mode == 0:
            src = gen_valid(rng)
        elif mode == 1:
            src = gen_structured(rng)
        else:
            src = gen_garbage(rng, corpus)
        with tempfile.NamedTemporaryFile("w", suffix=".cir", delete=False) as fh:
            fh.write(src)
            path = fh.name
        cmds = [["check", path], ["draw", path, "-o", "/tmp/qa/_fuzz.svg"]]
        if i % 4 == 0:
            cmds.append(["draw", path, "-o", "/tmp/qa/_fuzz.png"])
        for cmd in cmds:
            try:
                r = subprocess.run([binary] + cmd, capture_output=True, text=True, timeout=20)
            except subprocess.TimeoutExpired:
                timeouts += 1
                print(f"TIMEOUT iter={i} cmd={cmd[0]}")
                print(src[:500])
                break
            if "panicked" in r.stderr or r.returncode == 101 or r.returncode < 0:
                crashes += 1
                print(f"CRASH iter={i} cmd={cmd[0]} rc={r.returncode}")
                print(r.stderr[:800])
                print("--- input ---")
                print(src[:800])
        os.unlink(path)
    print(f"{iters} circuits, {crashes} crashes, {timeouts} timeouts")
    return 1 if (crashes or timeouts) else 0


if __name__ == "__main__":
    sys.exit(main())
