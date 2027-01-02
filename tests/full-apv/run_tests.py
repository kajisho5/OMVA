"""Cross-decode raw APV access units with FFmpeg's native decoder."""
from array import array
from pathlib import Path
import random
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
PROGRAM = ROOT / "target/release/examples/full_apv"
FF = ["ffmpeg", "-nostdin", "-v", "error", "-xerror"]
FORMATS = {33: "yuv422p10le", 44: "yuv422p12le", 55: "yuv444p10le", 66: "yuv444p12le",
           77: "yuva444p10le", 88: "yuva444p12le", 99: "gray10le"}


def run(args, data):
    return subprocess.run(args, input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)


def frame(profile, w, h):
    # Distinct planes, both frequency axes, random fine detail and alpha.
    rng = random.Random(9924+profile)
    depth = 12 if profile in (44, 66, 88) else 10
    samples = array("H")
    n = 1 if profile == 99 else 4 if profile in (77, 88) else 3
    for c in range(n):
        width = w//2 if c and profile in (33, 44) else w
        for j in range(h):
            for i in range(width):
                value = ((j*7 + i*19 + c*331 + rng.randrange(37)) << (depth-10)) % (1 << depth)
                samples.append(value)
    if sys.byteorder != "little":
        samples.byteswap()
    return samples.tobytes()


def both(wire, original, profile, mode):
    assert len(wire)-4 == int.from_bytes(wire[:4], "big")
    native = run([*FF, "-c:v", "apv", "-f", "apv", "-i", "-", "-f", "rawvideo", "-"], wire).stdout
    decoded = run([PROGRAM, "decode"], wire)
    assert len(original) == len(native) and decoded.stdout == native, (profile, mode)
    assert f"profile {profile} ".encode() in decoded.stderr
    if mode == "custom":
        assert b"metadata 1" in decoded.stderr
    if mode != "liboapv" and len(original) > 100000:
        assert b"tiles 4" in decoded.stderr
    return native


def cross():
    cases = 0
    for profile, fmt in FORMATS.items():
        wide = "12" in fmt
        joined = bytearray()
        result = bytearray()
        for w, h, qp in [(320, 192, 16), (318, 179, 0), (64, 48, 75 if wide else 63)]:
            raw = frame(profile, w, h)
            if w != 318:
                encoded = run([*FF, "-f", "rawvideo", "-s", f"{w}x{h}", "-pix_fmt", fmt, "-i", "-",
                               "-c:v", "liboapv", "-preset", "fastest", "-qp", str(min(qp, 63)),
                               "-f", "apv", "-"], raw).stdout
                both(encoded, raw, profile, "liboapv")
                cases += 1
            for mode in ("default", "custom"):
                encoded = run([PROGRAM, "encode", str(w), str(h), str(profile), str(qp), "16", "8", mode], raw).stdout
                decoded = both(encoded, raw, profile, mode)
                if qp == 0:
                    a, b = array("H", raw), array("H", decoded)
                    if sys.byteorder != "little":
                        a.byteswap()
                        b.byteswap()
                    mse = sum((x-y)**2 for x, y in zip(a, b))/len(a)
                    assert mse < (64 if wide else 4), (profile, mode, mse)
                joined.extend(encoded)
                result.extend(decoded)
                cases += 1
        assert run([PROGRAM, "decode"], joined).stdout == result
        print("PASS", fmt, flush=True)
    print("PASS", cases, "byte-identical cross-decodes")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_apv"], cwd=ROOT, check=True)
    cross()
