"""Measure decoded pictures and independently integrate the H.262 Annex C buffer."""
from fractions import Fraction
import os
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
ENC = ROOT / "target/release/examples/full_mpeg2_encoder"
RATES = [Fraction(v) for v in ("24000/1001", "24", "25", "30000/1001", "30", "50", "60000/1001", "60")]
FF = ["ffmpeg", "-nostdin", "-y", "-hide_banner", "-xerror"]


def call(args, **kwargs):
    return subprocess.run(args, check=True, stderr=subprocess.PIPE, **kwargs)


def verify(data, count, code, rate, profile, scan):
    # Recover all timing fields from bytes, ignoring encoder diagnostics.
    bits = "".join(f"{v:08b}" for v in data[:22])
    assert data[:4] == b"\0\0\1\xb3" and data[-4:] == b"\0\0\1\xb7"
    assert int(bits[60:64], 2) == code
    assert int(bits[132:140], 2) in ([68, 72] if profile == 420 else [130, 133])
    assert bits[140] == ("1" if scan == "p" else "0")
    assert int(bits[141:143], 2) == (1 if profile == 420 else 2)
    peak = int(bits[147:159] + bits[64:82], 2)*400
    capacity = int(bits[160:168] + bits[83:93], 2)*16384
    assert peak == (int(rate[1:])+399)//400*400
    assert capacity == {68: 9781248, 72: 1835008, 130: 47185920, 133: 9437184}[int(bits[132:140], 2)]
    starts = [m.start() for m in re.finditer(b"\0\0\x01\0", data)]
    assert len(starts) == count and starts[0] == 22
    headers = [int.from_bytes(data[o+4:o+8], "big") for o in starts]
    assert sorted(x >> 22 for x in headers) == list(range(count))
    delays = [Fraction((x >> 3) & 65535, 90000) for x in headers]
    duration = 1/RATES[code-1]
    if rate[0] == "c":
        assert all(d < Fraction(65535, 90000) for d in delays)
        arrivals = [8*(b-a)/(delays[i]-delays[i+1]+duration) for i, (a, b) in enumerate(zip(starts, starts[1:]))]
        assert max(arrivals) == min(arrivals) <= peak
        assert abs(int(rate[1:])-arrivals[0]) < 8/duration
        fill = (starts[0]+4)*8 + arrivals[0]*delays[0]
    else:
        assert all(d == Fraction(65535, 90000) for d in delays)
        fill = capacity
    maximum = 0
    for i, (a, b) in enumerate(zip([0] + starts[1:], starts[1:] + [len(data)])):
        fill = min(fill, (len(data)-a)*8)
        maximum = max(maximum, fill)
        consumed = (b-a)*8
        assert consumed <= fill <= capacity, (i, consumed, fill, capacity)
        fill -= consumed
        if rate[0] == "c":
            fill += duration*arrivals[0]
        else:
            fill = min(capacity, fill+duration*peak)
    return maximum, capacity


def encode(w, h, n, profile, scan, code, rate, q, order):
    with open("raw", "rb") as src, open("ours.m2v", "wb") as out:
        result = call([ENC, *map(str, (w, h, n, profile, scan, code, rate, q, order))], stdin=src, stdout=out)
    data = Path("ours.m2v").read_bytes()
    vbv = verify(data, n, code, rate, profile, scan)
    call([*FF, "-i", "ours.m2v", "-fps_mode", "passthrough", "-f", "rawvideo", "decoded"])
    assert Path("decoded").stat().st_size == Path("raw").stat().st_size
    return len(data), result.stderr, vbv


def known():
    # Moving alternating fields and exact flat chroma. Opposite field
    # displacements prevent a single vector from explaining both.
    w, h, n = 112, 48, 6
    for profile in (420, 422):
        raw = bytearray()
        for frame in range(n):
            for j in range(h):
                shift = -frame if j % 2 else frame
                row = bytes(24 + 16*((i//8+shift) % 11) for i in range(w))
                raw.extend(row)
            for v in (84, 177):
                raw.extend(bytes([v])*(w*h//(4 if profile == 420 else 2)))
        Path("raw").write_bytes(raw)
        for code in range(1, 9):
            for i, scan in enumerate(("p", "t", "b")):
                rate = "c3456789" if (i+code) % 2 else "v12345678"
                _, info, _ = encode(w, h, n, profile, scan, code, rate, 1, "b" if i == 0 else "p")
                decoded = Path("decoded").read_bytes()
                assert max(abs(x-y) for x, y in zip(raw, decoded)) <= 2
                if scan != "p":
                    assert re.search(rb"field [1-9]", info)
    print("PASS both profiles at all eight rates, progressive and both field orders", flush=True)


def compare(profile, scan):
    w, h, n = 1920, 1080, 16
    fmt = f"yuv{profile}p"
    signal = "rate=25" if scan == "p" else "rate=50,tinterlace=mode=interleave_top"
    call([*FF, "-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:{signal}",
          "-frames:v", str(n), "-pix_fmt", fmt, "-f", "rawvideo", "raw"])
    args = ["-s", f"{w}x{h}", "-pix_fmt", fmt, "-r", "25", "-f", "rawvideo", "-i", "raw"]

    def quality(path):
        info = call([*FF, *args, "-i", path, "-lavfi", "psnr", "-f", "null", "-"]).stderr
        return float(re.search(rb"average:([0-9.]+)", info)[1])

    size, info, vbv = encode(w, h, n, profile, scan, 3, "v80000000", 4, "b")
    assert re.search(rb"moving [1-9]", info)
    if scan != "p":
        assert re.search(rb"field [1-9]", info)
    target = quality("ours.m2v")
    flags = [] if scan == "p" else ["-flags", "+ildct+ilme", "-vf", "setfield=tff"]
    ref = []
    for q in (4, 3, 5):
        call([*FF, *args, "-c:v", "mpeg2video", "-g", "100", "-bf", "2",
              "-q:v", str(q), *flags, "ref.m2v"])
        ref.append((quality("ref.m2v"), Path("ref.m2v").stat().st_size))
        if min(ref)[0] <= target <= max(ref)[0] and len(ref) > 1:
            break
    low = max(p for p in ref if p[0] <= target)
    high = min(p for p in ref if p[0] >= target)
    matched = low[1] if low == high else low[1] + (high[1]-low[1])*(target-low[0])/(high[0]-low[0])
    print(profile, scan, size, target, ref, "ratio", size/matched, "VBV peak/capacity", vbv, flush=True)
    assert size <= 1.3*min(matched, low[1], high[1])
    _, _, vbv = encode(w, h, n, profile, scan, 3, "c30000000", 4, "b")
    print("CBR VBV peak/capacity", vbv, flush=True)


if __name__ == "__main__":
    call(["cargo", "build", "--release", "--example", "full_mpeg2_encoder"], cwd=ROOT)
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        known()
        for fmt in (420, 422):
            for fields in ("p", "t"):
                compare(fmt, fields)
        os.chdir(ROOT)
