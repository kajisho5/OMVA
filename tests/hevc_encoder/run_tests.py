"""Generate raw pictures and verify every reconstructed plane independently."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXAMPLES = ROOT / "target" / "release" / "examples"
ENCODE = EXAMPLES / "hevc_encode"
DECODE = EXAMPLES / "hevc_decode"


def run(*args):
    subprocess.run(args, check=True, timeout=90)


def check(tmp, fmt, depth, size, frames):
    w, h = size
    pix = ["gray", "yuv420p", "yuv422p", "yuv444p"][fmt] + (f"{depth}le" if depth > 8 else "")
    case = f"{w}x{h}-{pix}"
    raw = tmp / (case + ".yuv")
    bit = tmp / (case + ".bit")
    own = tmp / "own.yuv"
    other = tmp / "other.yuv"
    run("ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"testsrc2=s={w}x{h}:r=24",
        "-frames:v", str(frames), "-pix_fmt", pix, "-f", "rawvideo", raw)
    run(ENCODE, str(w), str(h), str(depth), str(fmt), raw, bit)
    run(DECODE, bit, own)
    run("ffmpeg", "-v", "error", "-xerror", "-y", "-c:v", "hevc", "-i", bit,
        "-pix_fmt", pix, "-f", "rawvideo", other)
    if not raw.stat().st_size or own.read_bytes() != raw.read_bytes() or other.read_bytes() != raw.read_bytes():
        raise AssertionError(f"round trip failed for {case}")
    print(case, frames, raw.stat().st_size, bit.stat().st_size, "exact")


def lossy(tmp, depth):
    pix = 'yuv420p' if depth == 8 else 'yuv420p10le'
    w, h, frames = 130, 98, 8
    raw = tmp / f'lossy-{depth}.yuv'
    run('ffmpeg', '-v', 'error', '-f', 'lavfi', '-i', f'testsrc2=s={w}x{h}:r=25,format={pix}',
        '-frames:v', str(frames), '-f', 'rawvideo', raw)
    lengths = []
    for args in [('--qp','12'), ('--qp','39'), ('--bitrate','150000','25')]:
        bit = tmp / f'lossy-{depth}-{args[1]}.bit'
        own, other = tmp/'own.yuv', tmp/'other.yuv'
        run(ENCODE, str(w), str(h), str(depth), '1', raw, bit, *args)
        run(DECODE, bit, own)
        run('ffmpeg', '-v', 'error', '-xerror', '-y', '-c:v', 'hevc', '-i', bit,
            '-pix_fmt', pix, '-f', 'rawvideo', other)
        assert own.stat().st_size == raw.stat().st_size
        assert own.read_bytes() == other.read_bytes() != raw.read_bytes()
        lengths.append(bit.stat().st_size)
    assert lengths[0] > lengths[1]
    print(pix, 'lossy QP and rate control', lengths)


def main():
    run("cargo", "build", "--release", "--example", "hevc_encode", "--example", "hevc_decode")
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        for depth in (8, 10):
            lossy(tmp, depth)
        for depth in [8, 9, 10, 12]:
            for fmt in range(4):
                check(tmp, fmt, depth, (130, 98), 3)
        check(tmp, 1, 8, (32, 32), 1)
        check(tmp, 1, 8, (34, 34), 257)
        check(tmp, 1, 10, (320, 240), 5)


if __name__ == "__main__":
    main()
