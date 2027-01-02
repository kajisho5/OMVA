"""Exercise both plane widths, cropping, display order, hashes and wavefronts."""
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
DEC = ROOT / "target/release/examples" / ("hevc_decode.exe" if os.name == "nt" else "hevc_decode")
FF = ["ffmpeg", "-v", "error", "-y"]


def run(*args, data=None):
    return subprocess.run(args, input=data, check=True, stdout=subprocess.PIPE, timeout=90).stdout


def check(work, depth, lossless):
    source, out = work / "input.bit", work / "out.yuv"
    fmt = "yuv420p" if depth == 8 else f"yuv420p{depth}le"
    size, count = ("146x114", 4) if lossless else ("640x360", 12)
    params = "log-level=error:pools=2:frame-threads=1:wpp=1:bframes=3:hash=1"
    if lossless:
        # Independent ramp on each frame, including both extremes.
        raw = b"".join(((j + t*71) % (1 << depth)).to_bytes((depth+7)//8, "little")
                       for t in range(count) for j in range(146*114*3//2))
        run(*FF, "-f", "rawvideo", "-s", size, "-pix_fmt", fmt, "-i", "-",
            "-c:v", "libx265", "-x265-params", params + ":lossless=1", "-f", "hevc", source, data=raw)
    else:
        run(*FF, "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=30,format={fmt}",
            "-frames:v", str(count), "-c:v", "libx265", "-x265-params", params, "-f", "hevc", source)
    reference = run(*FF, "-i", source, "-pix_fmt", fmt, "-f", "rawvideo", "-")
    if lossless and reference != raw:
        raise AssertionError("lossless fixture differs from input")
    if run(DEC, "--check", source).strip() != f"verified {count} pictures".encode():
        raise AssertionError("wrong number of pictures")
    run(DEC, source, out)
    if not reference or out.read_bytes() != reference:
        raise AssertionError((fmt, size, "wrong planar bytes"))
    out.unlink()
    source.write_bytes(source.read_bytes()[:9])
    bad = subprocess.run([DEC, source, out], capture_output=True, timeout=10)
    if bad.returncode != 1 or out.exists() or b"invalid_bitstream" not in bad.stderr:
        raise AssertionError("truncated stream accepted or wrong error")
    print("OK", fmt, size, count)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "hevc_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as folder:
        for bits in (8, 10, 12):
            for exact in (True, False):
                check(Path(folder), bits, exact)
