"""What Apple's software writes and reads (exploration)."""
import array, base64, json, math, os, struct, subprocess, sys, wave

HERE = os.path.dirname(os.path.abspath(__file__))
WORK = sys.argv[1]
BIN = sys.argv[2]
os.makedirs(WORK, exist_ok=True)
CONTAINERS = {b"moov", b"trak", b"mdia", b"minf", b"stbl", b"edts", b"udta", b"ilst"}
CLICKS = [1000, 20000, 52000]
COUNT = 52920


def path(name):
    return os.path.join(WORK, name)


def run(*command, show=False):
    p = subprocess.run(command, capture_output=True, text=True)
    if show or p.returncode:
        print("$", " ".join(command), "-> exit", p.returncode)
        print((p.stdout + p.stderr).rstrip()[:4000])
    return p


# ---------------------------------------------------------------- boxes

def tree(d, s, e):
    out = []
    while s + 8 <= e:
        n, t = struct.unpack(">I4s", d[s:s + 8])
        h = 8
        if n == 1:
            n, h = struct.unpack(">Q", d[s + 8:s + 16])[0], 16
        if n == 0:
            n = e - s
        if t in CONTAINERS:
            out.append([t, b"", tree(d, s + h, s + n)])
        elif t == b"meta":
            out.append([t, d[s + h:s + h + 4], tree(d, s + h + 4, s + n)])
        else:
            out.append([t, d[s + h:s + n], None])
        s += n
    return out


def built(nodes):
    out = b""
    for t, head, inner in nodes:
        body = head + (built(inner) if inner is not None else b"")
        out += struct.pack(">I4s", len(body) + 8, t) + body
    return out


def find(nodes, *names):
    for node in nodes:
        if node[0] == names[0]:
            return node if len(names) == 1 else find(node[2], *names[1:])


def without(nodes, wanted):
    """The tree without the boxes for which `wanted` is true."""
    return [[t, h, None if i is None else without(i, wanted)] for t, h, i in nodes if not wanted(t, h)]


def mdat_at(nodes):
    at = 0
    for node in nodes:
        if node[0] == b"mdat":
            return at + 8
        at += len(built([node]))


def save(name, nodes, before):
    """Write the file, with the positions of the samples corrected."""
    shift = mdat_at(nodes) - before
    stco = find(nodes, b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco")
    n = struct.unpack(">I", stco[1][4:8])[0]
    old = struct.unpack(f">{n}I", stco[1][8:8 + 4 * n])
    stco[1] = stco[1][:8] + struct.pack(f">{n}I", *[o + shift for o in old])
    open(path(name), "wb").write(built(nodes))


def show(nodes, depth=0):
    for t, h, i in nodes:
        text = ""
        if t in (b"elst", b"sgpd", b"sbgp", b"mvhd", b"tkhd", b"mdhd", b"ftyp", b"stts", b"stsd", b"stsz"):
            text = h[:120].hex()
        if t == b"----":
            text = repr(h)
        print("  " * depth + t.decode("latin1"), len(h), text)
        if i is not None:
            show(i, depth + 1)


# ---------------------------------------------------------------- sound

def signal(rate=44100, count=COUNT, channels=2):
    out = array.array("h")
    for i in range(count):
        v = 0.1 * math.sin(2 * math.pi * 440 * i / rate)
        for c in range(channels):
            w = v * (1 + c) / 2
            if i in CLICKS:
                w = 0.8
            out.append(round(w * 32767))
    return out


def write_wav(name, samples, rate=44100, channels=2):
    with wave.open(path(name), "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(samples.tobytes())


def read_wav_f32(name):
    d = open(path(name), "rb").read()
    at, data = 12, b""
    while at + 8 <= len(d):
        t, n = d[at:at + 4], struct.unpack("<I", d[at + 4:at + 8])[0]
        if t == b"data":
            data = d[at + 8:at + 8 + n]
        at += 8 + n + n % 2
    return array.array("f", data[:len(data) // 4 * 4])


def clicks(samples, channels=2):
    """The positions of the three largest peaks of the left channel."""
    left = samples[0::channels]
    order = sorted(range(len(left)), key=lambda i: -abs(left[i]))
    found = []
    for i in order:
        if all(abs(i - f) > 3000 for f in found):
            found.append(i)
        if len(found) == 3:
            break
    return sorted(found)


def look(name):
    """Every reader's view of one file."""
    out = {}
    wav = name.rsplit(".", 1)[0]
    p = run("afconvert", "-f", "WAVE", "-d", "LEF32", path(name), path(wav + ".af.wav"))
    if p.returncode == 0:
        s = read_wav_f32(wav + ".af.wav")
        out["afconvert"] = (len(s) // 2, clicks(s))
    os.makedirs(path(wav + ".av"), exist_ok=True)
    p = run(path("read"), path(name), path(wav + ".av"))
    try:
        r = json.loads(p.stdout)
        out["AVAudioFile"] = r.get("AVAudioFile")
        out["asset"] = {k: v for k, v in r.items() if k in ("duration", "error")}
        for t in r.get("tracks", []):
            b = t.get("sound", {}).get("buffers", [])
            out["track"] = {k: t[k] for k in ("start", "duration", "segments")}
            out["buffers"] = b[:3] + ["..."] + b[-2:]
            f = array.array("f", open(path(wav + ".av/0.f32"), "rb").read())
            out["AVAssetReader"] = (len(f) // 2, clicks(f), t["sound"].get("error"))
    except Exception as e:
        out["AVFoundation"] = f"{e}: {p.stdout[:300]} {p.stderr[:300]}"
    p = run(BIN + "/decode", path(name), "--output", path(wav + ".omva.wav"), "--overwrite")
    if p.returncode == 0:
        with wave.open(path(wav + ".omva.wav")) as w:
            s = array.array("h", w.readframes(w.getnframes()))
        out["omva"] = (len(s) // 2, clicks(s))
    print("=====", name)
    for k, v in out.items():
        print("  ", k, v)
    return out


def compare(name):
    """The largest difference between Apple's decoder and OMVA's, in steps of 16 bits."""
    wav = name.rsplit(".", 1)[0]
    a = read_wav_f32(wav + ".af.wav")
    with wave.open(path(wav + ".omva.wav")) as w:
        b = array.array("h", w.readframes(w.getnframes()))
    for lag in (0, 1024 * 2, -1024 * 2, 2112 * 2, 64 * 2):
        x, y = (a[lag:], b) if lag >= 0 else (a, b[-lag:])
        n = min(len(x), len(y))
        if n:
            print(f"   {name}: lag {lag // 2}: largest difference {max(abs(x[i] * 32768 - y[i]) for i in range(n)):.3f}"
                  f" of {n // 2} samples; {len(a) // 2} and {len(b) // 2}")


def dump(name):
    d = open(path(name), "rb").read()
    print(f"-----BEGIN {name} {len(d)}")
    print(base64.encodebytes(d).decode().rstrip())
    print(f"-----END {name}")


def step(f):
    print(f"\n######## {f.__name__}", flush=True)
    try:
        f()
    except Exception as e:
        import traceback
        traceback.print_exc(file=sys.stdout)
    sys.stdout.flush()


def versions():
    run("sw_vers", show=True)
    run("uname", "-m", show=True)
    run("xcrun", "swiftc", "--version", show=True)
    run("xcrun", "swiftc", "-O", os.path.join(HERE, "read.swift"), "-o", path("read"), show=True)
    run("afconvert", "-hf", show=True)


def encoders():
    write_wav("in.wav", signal())
    for name, options in {
        "lc.m4a": ["-f", "m4af", "-d", "aac", "-b", "128000"],
        "lc.mp4": ["-f", "mp4f", "-d", "aac", "-b", "128000"],
        "vbr.m4a": ["-f", "m4af", "-d", "aac", "-s", "3", "-u", "vbrq", "90"],
        "he.m4a": ["-f", "m4af", "-d", "aach", "-b", "64000"],
        "hev2.m4a": ["-f", "m4af", "-d", "aacp", "-b", "32000"],
        "ld.m4a": ["-f", "m4af", "-d", "aacl", "-b", "128000"],
        "eld.m4a": ["-f", "m4af", "-d", "aace", "-b", "64000"],
        "alac.m4a": ["-f", "m4af", "-d", "alac"],
        "lc.adts": ["-f", "adts", "-d", "aac", "-b", "128000"],
        "lc.caf": ["-f", "caff", "-d", "aac", "-b", "128000"],
    }.items():
        run("afconvert", *options, path("in.wav"), path(name), show=True)
        if os.path.exists(path(name)):
            run("afinfo", path(name), show=True)
            if name.endswith(("m4a", "mp4")):
                d = open(path(name), "rb").read()
                show(tree(d, 0, len(d)))
    dump("lc.m4a")


def readers():
    d = open(path("lc.m4a"), "rb").read()
    nodes = lambda: tree(d, 0, len(d))
    before = mdat_at(nodes())
    is_smpb = lambda t, h: t == b"----" and b"iTunSMPB" in h
    is_edit = lambda t, h: t == b"edts"
    is_roll = lambda t, h: t in (b"sgpd", b"sbgp")
    smpb = next((h for t, h, i in find(nodes(), b"moov", b"udta", b"meta", b"ilst")[2] if is_smpb(t, h)), None)
    print("iTunSMPB:", smpb)
    look("lc.m4a")
    compare("lc.m4a")
    variants = {
        "none": lambda t, h: is_smpb(t, h) or is_edit(t, h) or is_roll(t, h),
        "smpb_only": lambda t, h: is_edit(t, h) or is_roll(t, h),
        "edit_only": lambda t, h: is_smpb(t, h) or is_roll(t, h),
        "edit_roll": is_smpb,
        "edit_smpb": is_roll,
        "smpb_roll": is_edit,
        "roll_only": lambda t, h: is_smpb(t, h) or is_edit(t, h),
    }
    for name, wanted in variants.items():
        save(name + ".m4a", without(nodes(), wanted), before)
        look(name + ".m4a")

    # An edit list that states something else than iTunSMPB does.
    n = nodes()
    scale = struct.unpack(">I", find(n, b"moov", b"mvhd")[1][12:16])[0]
    media = struct.unpack(">I", find(n, b"moov", b"trak", b"mdia", b"mdhd")[1][12:16])[0]
    print("timescales", scale, media)

    def edited(name, edits, drop):
        n = without(nodes(), lambda t, h: drop(t, h) or is_edit(t, h))
        elst = struct.pack(">II", 0, len(edits)) + b"".join(struct.pack(">IiI", *e, 65536) for e in edits)
        trak = find(n, b"moov", b"trak")
        trak[2].insert(1, [b"edts", b"", [[b"elst", elst, None]]])
        save(name + ".m4a", n, before)
        look(name + ".m4a")

    keep = lambda t, h: False
    whole = 56 * 1024 * scale // media
    part = 20000 * scale // media
    edited("other_smpb_roll", [(part, 12112)], keep)
    edited("other_smpb", [(part, 12112)], is_roll)
    edited("other_roll", [(part, 12112)], is_smpb)
    edited("other_only", [(part, 12112)], lambda t, h: is_smpb(t, h) or is_roll(t, h))
    edited("zero_smpb", [(whole, 0)], is_roll)
    edited("zero_only", [(whole, 0)], lambda t, h: is_smpb(t, h) or is_roll(t, h))
    edited("zero_smpb_roll", [(whole, 0)], keep)
    edited("late_smpb_roll", [(scale // 2, -1), (part, 12112)], keep)


step(versions)
step(encoders)
step(readers)
