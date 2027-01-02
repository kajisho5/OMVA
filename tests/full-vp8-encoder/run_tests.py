"""Decode every output. Compare payload bytes at equal pooled YUV420 PSNR."""
import os
import pathlib
import random
import re
import subprocess
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
FF = ["ffmpeg", "-nostdin", "-hide_banner", "-y"]
PROGRAM = ROOT / "target/release/examples/full_vp8_encoder"


def run(args, **kwargs):
    return subprocess.run(args, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kwargs)


def payload(path, w, h, count):
    data = path.read_bytes()
    assert data[:4] == b"DKIF" and data[8:12] == b"VP80"
    assert int.from_bytes(data[12:14], "little") == w and int.from_bytes(data[14:16], "little") == h
    offset = 32
    for i in range(count):
        n = int.from_bytes(data[offset:offset+4], "little")
        pos = offset + 12
        assert n > 3 and pos + n <= len(data)
        tag = int.from_bytes(data[pos:pos+3], "little")
        assert (tag & 17) == (16 if i == 0 else 17)
        assert 0 < tag >> 5 < n
        offset = pos + n
    assert offset == len(data)
    return offset - 32 - count * 12


def encode(w, h, frames, rate, level, name="omva.ivf", both=False):
    with open("input.yuv", "rb") as src, open(name, "wb") as dst:
        info = subprocess.run([PROGRAM, str(w), str(h), str(frames), rate, level, "expected.yuv"],
                              stdin=src, stdout=dst, stderr=subprocess.PIPE, check=True).stderr.decode()
    size = payload(pathlib.Path(name), w, h, frames)
    expected = pathlib.Path("expected.yuv").read_bytes()
    assert len(expected) == pathlib.Path("input.yuv").stat().st_size
    for decoder in (["vp8", "libvpx"] if both else ["vp8"]):
        decoded = run([*FF, "-c:v", decoder, "-i", name, "-f", "rawvideo", "-"]).stdout
        assert decoded == expected, (decoder, w, h, rate, level, "reconstruction mismatch")
    return size, info


def source(w, h, n):
    run([*FF, "-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:rate=30",
         "-frames:v", str(n), "-pix_fmt", "yuv420p", "-f", "rawvideo", "input.yuv"])


def compare(w, h):
    n = 30
    source(w, h, n)
    raw = ["-s", f"{w}x{h}", "-pix_fmt", "yuv420p", "-r", "30", "-f", "rawvideo", "-i", "input.yuv"]

    def psnr(path):
        log = run([*FF, *raw, "-i", path, "-lavfi", "psnr", "-f", "null", "-"]).stderr
        return float(re.search(rb"average:([0-9.]+)", log)[1])

    size, info = encode(w, h, n, "q30", "auto", both=True)
    for field in ["moving", "split", "skipped", "filter_level"]:
        assert re.search(field + r": [1-9]", info)
    target = psnr("omva.ivf")
    print(w, h, "OMVA", size, target, flush=True)
    samples = []
    # Bracket the actual PSNR at adjacent libvpx quantizers. The smaller
    # stream alone must also satisfy the threshold, independent of interpolation.
    for q in (28, 29, 27, 30, 26, 31, 25, 32, 24):
        run([*FF, *raw, "-c:v", "libvpx", "-threads", "4", "-b:v", "0", "-crf", str(q),
             "-qmin", str(q), "-qmax", str(q), "ref.ivf"])
        score = psnr("ref.ivf")
        length = payload(pathlib.Path("ref.ivf"), w, h, n)
        print(w, h, "libvpx", q, length, score, flush=True)
        samples.append((score, length, q))
        below = [s for s in samples if s[0] < target]
        above = [s for s in samples if s[0] >= target]
        if below and above:
            lo, hi = max(below), min(above)
            assert abs(lo[2]-hi[2]) == 1
            matched = lo[1] + (hi[1]-lo[1])*(target-lo[0])/(hi[0]-lo[0])
            print(w, h, "matched ratio", size/matched, "conservative", size/min(lo[1], hi[1]), flush=True)
            assert size <= 1.5 * min(lo[1], hi[1], matched)
            return
    raise AssertionError("unbracketed PSNR")


def complete_input():
    # A 3 by 1 frame contains three Y and two samples per chroma plane.
    frame = bytes(range(7))
    saved = pathlib.Path("prior.yuv")
    saved.write_bytes(b"keep")
    for count, data in [(2, frame*2+b"!"), (2, frame*2+frame), (2, frame+frame[:-1]), (0, b"")]:
        result = subprocess.run([PROGRAM, "3", "1", str(count), "q40", "auto", saved],
                                input=data, capture_output=True, timeout=10)
        assert result.returncode == 1 and not result.stdout
        assert saved.read_bytes() == b"keep"
    result = run([PROGRAM, "3", "1", "2", "q40", "auto", saved], input=frame*2)
    assert result.stdout[:4] == b"DKIF" and len(saved.read_bytes()) == 14


def edge_cases():
    rng = random.Random(78)
    for _ in range(64):
        w, h = rng.randint(1, 300), rng.randint(1, 240)
        q = rng.choice([0, 1, 2, 3, 4, 127, 125, rng.randrange(128)])
        size = w*h + 2*((w+1)//2)*((h+1)//2)
        a = rng.randbytes(size)
        b = rng.randbytes(size)
        shift = rng.randrange(4, 24)
        pathlib.Path("input.yuv").write_bytes(a+b+a+(a[shift:]+a[:shift])+a)
        encode(w, h, 5, "q"+str(q), str(rng.randrange(64)), both=True)
    source(320, 192, 20)
    low, _ = encode(320, 192, 20, "q12", "0")
    high, _ = encode(320, 192, 20, "q60", "0")
    assert low > high
    source(320, 192, 120)
    for target in (350000, 700000):
        size, _ = encode(320, 192, 120, "b"+str(target), "auto", both=True)
        actual = size*8*30/120
        print("rate", target, actual, flush=True)
        assert abs(actual-target) < target*0.05


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_vp8_encoder"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        os.chdir(tmp)
        complete_input()
        edge_cases()
        compare(1280, 720)
        compare(1920, 1080)
        os.chdir(ROOT)
    print("PASS VP8 reference pictures, motion, bitrate and matched quality")
