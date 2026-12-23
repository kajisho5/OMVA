"""What Apple's software writes and reads (exploration, second round)."""
import array, base64, json, math, os, random, shutil, struct, subprocess, sys, wave

HERE = os.path.dirname(os.path.abspath(__file__))
WORK = sys.argv[1]
BIN = sys.argv[2]
os.makedirs(WORK, exist_ok=True)
CONTAINERS = {b"moov", b"trak", b"mdia", b"minf", b"stbl", b"edts", b"udta", b"ilst", b"moof", b"traf", b"mvex"}
CLICKS = [1000, 20000, 52000]
COUNT = 52920


def path(name):
    return os.path.join(WORK, name)


def run(*command, show=False, limit=1500):
    p = subprocess.run(command, capture_output=True, text=True)
    if show or p.returncode:
        print("$", " ".join(os.path.basename(c) if "/" in c else c for c in command), "-> exit", p.returncode)
        print((p.stdout + p.stderr).rstrip()[:limit])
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
        if n < h:
            break
        if t in CONTAINERS:
            out.append([t, b"", tree(d, s + h, s + n)])
        elif t == b"meta" and d[s + h + 4:s + h + 8] != b"hdlr":
            out.append([t, d[s + h:s + h + 4], tree(d, s + h + 4, s + n)])
        elif t == b"meta":
            out.append([t, b"", tree(d, s + h, s + n)])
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
    return [[t, h, None if i is None else without(i, wanted)] for t, h, i in nodes if not wanted(t, h)]


def mdat_at(nodes):
    at = 0
    for node in nodes:
        if node[0] == b"mdat":
            return at + 8
        at += len(built([node]))


def save(name, nodes, before):
    shift = mdat_at(nodes) - before
    stco = find(nodes, b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco")
    n = struct.unpack(">I", stco[1][4:8])[0]
    old = struct.unpack(f">{n}I", stco[1][8:8 + 4 * n])
    stco[1] = stco[1][:8] + struct.pack(f">{n}I", *[o + shift for o in old])
    open(path(name), "wb").write(built(nodes))


SHOWN = (b"elst", b"sgpd", b"sbgp", b"mvhd", b"mdhd", b"ftyp", b"stts", b"stsd", b"tref", b"cslg", b"stps", b"tapt",
         b"tfhd", b"tfdt", b"trex", b"hdlr", b"ctts", b"stss", b"meta", b"sdtp", b"stsz", b"gmhd", b"dinf", b"load")


def show(nodes, depth=0):
    for t, h, i in nodes:
        text = h[:90].hex() if t in SHOWN else ""
        if t == b"----":
            text = repr(h)
        print("  " * depth + t.decode("latin1"), len(h), text)
        if i is not None:
            show(i, depth + 1)


def layout(name):
    d = open(path(name), "rb").read()
    print("--- boxes of", name, len(d))
    show(tree(d, 0, len(d)))


# ---------------------------------------------------------------- sound

def write_wav(name, samples, rate=44100, channels=2):
    with wave.open(path(name), "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(2)
        w.setframerate(rate)
        w.writeframes(samples.tobytes())


def signal(rate=44100, count=COUNT, channels=2):
    out = array.array("h")
    for i in range(count):
        v = 0.1 * math.sin(2 * math.pi * 440 * i / rate)
        out.extend([round((0.8 if i in CLICKS else v * (1 + c) / 2) * 32767) for c in range(channels)])
    return out


def read_wav_f32(name):
    d = open(path(name), "rb").read()
    at, data = 12, b""
    while at + 8 <= len(d):
        t, n = d[at:at + 4], struct.unpack("<I", d[at + 4:at + 8])[0]
        if t == b"data":
            data = d[at + 8:at + 8 + n]
        at += 8 + n + n % 2
    return array.array("f", data[:len(data) // 4 * 4])


def read_wav_s16(name):
    with wave.open(path(name)) as w:
        return array.array("h", w.readframes(w.getnframes())), w.getnchannels()


def clicks(samples, channels=2, scale=1.0):
    """The positions of the samples of the left channel that are far louder than the tone."""
    left = samples[0::channels]
    found = []
    for i in sorted((i for i in range(len(left)) if abs(left[i]) > 0.3 * scale), key=lambda i: -abs(left[i])):
        if all(abs(i - f) > 3000 for f in found):
            found.append(i)
    return sorted(found)


def look(name, quiet=False):
    """Every reader's view of one file with sound only."""
    wav = name.rsplit(".", 1)[0]
    out = {}
    p = run("afconvert", "-f", "WAVE", "-d", "LEF32", path(name), path(wav + ".af.wav"))
    if p.returncode == 0:
        s = read_wav_f32(wav + ".af.wav")
        out["afconvert"] = (len(s) // 2, clicks(s))
    os.makedirs(path(wav + ".av"), exist_ok=True)
    p = run(path("read"), path(name), path(wav + ".av"))
    try:
        r = json.loads(p.stdout)
        t = r["tracks"][0]
        out["AVAudioFile"] = r["AVAudioFile"]["length"] if isinstance(r["AVAudioFile"], dict) else r["AVAudioFile"]
        f = array.array("f", open(path(wav + ".av/0.f32"), "rb").read())
        out["AVAssetReader"] = (len(f) // 2, clicks(f))
        out["segments"] = [[round(v * 44100) if not isinstance(v, bool) else v for v in s] for s in t["segments"]]
        if "error" in r or "error" in t["sound"]:
            out["error"] = (r.get("error"), t["sound"].get("error"))
    except Exception as e:
        out["AVFoundation"] = f"{e}: {p.stdout[:300]} {p.stderr[:300]}"
    p = run(BIN + "/decode", path(name), "--output", path(wav + ".omva.wav"), "--overwrite")
    if p.returncode == 0:
        s, c = read_wav_s16(wav + ".omva.wav")
        out["omva"] = (len(s) // c, clicks(s, c, 32768))
    print(f"{name:28}", " ".join(f"{k}={v}" for k, v in out.items()), flush=True)
    return out


def dump(name):
    d = open(path(name), "rb").read()
    print(f"-----BEGIN {name} {len(d)}")
    print(base64.encodebytes(d).decode().rstrip())
    print(f"-----END {name}")


def step(f):
    print(f"\n######## {f.__name__}", flush=True)
    try:
        f()
    except Exception:
        import traceback
        traceback.print_exc(file=sys.stdout)
    sys.stdout.flush()


def tools():
    for name in ("read", "make"):
        run("xcrun", "swiftc", "-O", "-suppress-warnings", f"{HERE}/{name}.swift", "-o", path(name), show=True)
    run("brew", "info", "ffmpeg", show=True, limit=600)
    run("brew", "install", "--quiet", "ffmpeg", show=True, limit=400)
    run("ffmpeg", "-version", show=True, limit=200)


def matrix():
    write_wav("in.wav", signal())
    run("afconvert", "-f", "m4af", "-d", "aac", "-b", "128000", path("in.wav"), path("lc.m4a"))
    run("afconvert", "-f", "mp4f", "-d", "aac", "-b", "128000", path("in.wav"), path("lc.mp4"))
    m4a = open(path("lc.m4a"), "rb").read()
    udta = find(tree(m4a, 0, len(m4a)), b"moov", b"udta")
    d = open(path("lc.mp4"), "rb").read()
    nodes = lambda: tree(d, 0, len(d))
    before = mdat_at(nodes())
    whole = 54 * 1024

    def variant(name, edits, roll=True, smpb=None, brand=None):
        n = without(nodes(), lambda t, h: t == b"edts" or (not roll and t in (b"sgpd", b"sbgp")))
        if edits:
            elst = struct.pack(">II", 0, len(edits)) + b"".join(struct.pack(">IiI", *e, 65536) for e in edits)
            find(n, b"moov", b"trak")[2].insert(1, [b"edts", b"", [[b"elst", elst, None]]])
        if smpb:
            text = b" 00000000 %08X %08X %016X" % smpb + b" 00000000" * 8
            old = find([udta], b"udta", b"meta", b"ilst", b"----")[1]
            item = old[:-len(text)] + text
            u = tree(built([udta]), 0, len(built([udta])))
            find(u, b"udta", b"meta", b"ilst", b"----")[1] = item
            find(n, b"moov")[2].append(u[0])
        if brand:
            f = find(n, b"ftyp")
            f[1] = brand + b"\0\0\2\0" + brand
        save(name, n, before)
        look(name)

    apple = (2112, 264, 52920)
    print("whole media:", whole)
    for roll in (True, False):
        r = "roll" if roll else "noroll"
        variant(f"{r}_no_edit.mp4", None, roll)
        for at in (0, 1024, 2048, 2112, 3000, 12112):
            variant(f"{r}_edit_{at}.mp4", [(20000, at)], roll)
        variant(f"{r}_edit_0_whole.mp4", [(whole, 0)], roll)
        variant(f"{r}_edit_2112_rest.mp4", [(whole - 2112, 2112)], roll)
        variant(f"{r}_two_edits.mp4", [(10000, 2112), (10000, 22112)], roll)
        variant(f"{r}_late.mp4", [(10000, -1), (20000, 2112)], roll)
        variant(f"{r}_smpb.mp4", None, roll, apple)
        variant(f"{r}_smpb_edit_0_whole.mp4", [(whole, 0)], roll, apple)
        variant(f"{r}_smpb_edit_2112.mp4", [(52920, 2112)], roll, apple)
        variant(f"{r}_smpb_edit_12112.mp4", [(20000, 12112)], roll, apple)
        variant(f"{r}_smpb_edit_1024.mp4", [(20000, 1024)], roll, apple)
    variant("smpb_2048.mp4", None, False, (2048, whole - 2048 - 50000, 50000))
    variant("smpb_short_padding.mp4", None, False, (2112, 0, 52920))
    variant("smpb_long_padding.mp4", None, False, (2112, 5000, 52920))
    variant("smpb_too_long.mp4", None, False, (2112, 264, 60000))
    variant("smpb_late_priming.mp4", None, False, (60000, 0, 1000))
    variant("smpb_zero_total.mp4", None, False, (2112, 264, 0))
    variant("smpb_zero.mp4", None, False, (0, 0, whole))
    for roll in (True, False):
        r = "roll" if roll else "noroll"
        variant(f"qt_{r}_no_edit.mov", None, roll, None, b"qt  ")
        variant(f"qt_{r}_edit_0_whole.mov", [(whole, 0)], roll, None, b"qt  ")
        variant(f"qt_{r}_edit_2112.mov", [(20000, 2112)], roll, None, b"qt  ")
        variant(f"qt_{r}_edit_1024.mov", [(20000, 1024)], roll, None, b"qt  ")


def decoders():
    """OMVA's decoder beside Apple's, on what Apple's encoder writes."""
    random.seed(1)
    for name, rate, channels, bits in (("a", 44100, 2, 128000), ("b", 48000, 2, 64000), ("c", 48000, 1, 64000),
                                       ("d", 32000, 2, 96000), ("e", 22050, 1, 32000), ("f", 44100, 2, 256000),
                                       ("g", 16000, 1, 24000), ("h", 8000, 1, 16000), ("i", 96000, 2, 256000)):
        n = 3 * rate
        out = array.array("h")
        level = [0.0] * channels
        for i in range(n):
            t = i / rate
            for c in range(channels):
                level[c] = 0.95 * level[c] + 0.05 * random.uniform(-1, 1)
                v = 0.2 * math.sin(2 * math.pi * (200 + 900 * t * (c + 1)) * t) + level[c]
                v += 0.4 * math.exp(-60 * (t * 4 % 1)) * math.sin(2 * math.pi * 3000 * t)
                out.append(max(-32767, min(32767, round(v * 20000))))
        write_wav(f"d_{name}.wav", out, rate, channels)
        run("afconvert", "-f", "mp4f", "-d", "aac", "-b", str(bits), path(f"d_{name}.wav"), path(f"d_{name}.mp4"))
        run("afconvert", "-f", "WAVE", "-d", "LEF32", path(f"d_{name}.mp4"), path(f"d_{name}.af.wav"))
        run(BIN + "/decode", path(f"d_{name}.mp4"), "--output", path(f"d_{name}.omva.wav"), "--overwrite")
        a, (b, _) = read_wav_f32(f"d_{name}.af.wav"), read_wav_s16(f"d_{name}.omva.wav")
        m = min(len(a), len(b))
        worst = max(abs(a[i] * 32768 - b[i]) for i in range(m))
        square = sum((a[i] * 32768 - b[i]) ** 2 for i in range(m)) / m
        print(f"{rate} Hz, {channels} channels, {bits} bit/s: {len(a) // channels} and {len(b) // channels} samples, "
              f"largest difference {worst:.2f} steps of 16 bits, effective {square ** 0.5:.3f}", flush=True)


def view(name):
    os.makedirs(path(name + ".av"), exist_ok=True)
    p = run(path("read"), path(name), path(name + ".av"))
    try:
        return json.loads(p.stdout)
    except ValueError:
        return {"error": (p.stdout + p.stderr)[:600]}


def check(name, start, end, title=""):
    """Does Apple's software show what the source shows from `start` to `end`?"""
    r = view(name)
    print(f"{name:26} {title} duration={r.get('duration')} error={r.get('error')}")
    for i, t in enumerate(r.get("tracks", [])):
        if t["type"] == "vide":
            expected = [math.floor((start + (k + 0.5) / 30) * 30 + 1e-6) for k in range(round((end - start) * 30))]
            wrong = [(k, s, e) for k, (s, e) in enumerate(zip(t["shown"], expected)) if s != e % 256]
            decoded = [(round(p[0] * 30, 3), int(p[1])) for p in t["pictures"]]
            print(f"   video: start={t['start']} duration={t['duration']} segments={t['segments']}")
            print(f"      shown: {len(t['shown'])} of {len(expected)}, wrong: {wrong[:6]}")
            print(f"      decoded: {decoded[:4]} ... {decoded[-2:]}")
        elif t["type"] == "soun":
            f = array.array("f", open(path(f"{name}.av/{i}.f32"), "rb").read())
            found = [c / 48000 for c in clicks(f)]
            expected = [k + 0.5 - start for k in range(1000) if start <= k + 0.5 < end]
            off = [round((a - b) * 48000) for a, b in zip(found, expected)]
            print(f"   sound: start={t['start']} duration={t['duration']} segments={t['segments']}")
            print(f"      {len(f) // 2} samples, clicks off by {off} samples, {len(found)} of {len(expected)};"
                  f" buffers {t['sound']['buffers'][:2]}")
        else:
            print(f"   {t['type']}: start={t['start']} duration={t['duration']}")
    sys.stdout.flush()


def movies():
    for name, arguments in {
        "plain.mov": ["mov", "h264", "4"],
        "plain.mp4": ["mp4", "h264", "4"],
        "hevc.mov": ["mov", "hevc", "2"],
        "fragments.mov": ["mov", "h264", "4", "fragments"],
        "camera.mov": ["mov", "h264", "2", "timecode", "metadata", "rotated"],
        "timecode.mov": ["mov", "h264", "2", "timecode"],
        "metadata.mov": ["mov", "h264", "2", "metadata"],
        "late.mov": ["mov", "h264", "3", "late"],
        "sound.m4a": ["m4a", "none", "2"],
    }.items():
        p = run(path("make"), path(name), *arguments)
        if p.returncode or not os.path.exists(path(name)):
            continue
        layout(name)
        for tool in ("probe", "analyze"):
            p = run(f"{BIN}/{tool}", path(name))
            if tool == "probe" and p.returncode == 0:
                j = json.loads(p.stdout)
                print("   probe:", [{k: s.get(k) for k in ("codec_name", "codec_type", "width", "height", "duration", "start_time")}
                                    for s in j["streams"]], j["format"]["duration"])
        run(f"{BIN}/frame", path(name), "--time", "1.0", "--output", path(name + ".png"), "--overwrite")
        run(f"{BIN}/black", path(name))
        if name != "sound.m4a":
            check(name, 0, float(arguments[2]))


def edited():
    sources = [n for n in ("plain.mov", "plain.mp4", "fragments.mov", "late.mov", "camera.mov") if os.path.exists(path(n))]
    if shutil.which("ffmpeg"):
        run("ffmpeg", "-v", "error", "-y", "-i", path("plain.mp4"), "-c:v", "libx264", "-bf", "3", "-g", "45", "-c:a", "aac",
            path("x264.mp4"))
        check("x264.mp4", 0, 4)
        sources.append("x264.mp4")
    for source in sources:
        length = {"late.mov": 3, "camera.mov": 2}.get(source, 4)
        base, ext = source.split(".")
        out = f"{base}_{ext}_remux.{ext}"
        if run(f"{BIN}/remux", path(source), "--output", path(out), "--overwrite").returncode == 0:
            check(out, 0, length)
        for start, end in ((0.0, 1.5), (1.4, 1.9), (0.35, 1.75)):
            out = f"{base}_{ext}_{start}.{ext}"
            if run(f"{BIN}/cut", path(source), "--start", str(start), "--end", str(end), "--output", path(out),
                   "--overwrite").returncode == 0:
                check(out, start, end)
        out = f"{base}_{ext}_sound.m4a"
        if run(f"{BIN}/extract", path(source), "--output", path(out), "--overwrite").returncode == 0:
            check(out, 0, length)
    for a, b in (("plain_mov_0.0.mov", "plain_mov_1.4.mov"), ("plain_mp4_0.35.mp4", "plain_mp4_1.4.mp4")):
        out = "joined_" + a
        if run(f"{BIN}/join", path(a), path(b), "--output", path(out), "--overwrite").returncode == 0:
            r = view(out)
            for i, t in enumerate(r.get("tracks", [])):
                if t["type"] == "vide":
                    print(out, "shown", t["shown"])
                if t["type"] == "soun":
                    f = array.array("f", open(path(f"{out}.av/{i}.f32"), "rb").read())
                    print(out, "clicks", [round(c / 48000, 5) for c in clicks(f)], len(f) // 2, t["segments"])


def files():
    for name in ("lc.mp4", "camera.mov", "fragments.mov", "sound.m4a"):
        if os.path.exists(path(name)) and os.path.getsize(path(name)) < 150000:
            dump(name)


for f in (tools, matrix, decoders, movies, edited, files):
    step(f)
