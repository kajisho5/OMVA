"""Independent JPEG and elementary Motion JPEG checks using synthetic inputs."""
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
FF = ["ffmpeg", "-nostdin", "-v", "error", "-xerror"]


def run(*args):
    return subprocess.check_output(args, timeout=30)


def compare(src, raw, pix, length, count):
    ref = run(*FF, "-f", "mjpeg", "-i", src, "-pix_fmt", pix, "-f", "rawvideo", "-")
    info = run(BIN / "jpeg_decode", src, raw)
    data = raw.read_bytes()
    raw.unlink()
    assert info.endswith(f"frames={count}\n".encode()), info
    assert len(data) == length == len(ref), (pix, len(data), length, len(ref))
    # T.81 A.3.3 gives the mathematical IDCT. Integer implementations round
    # differently. Check EVERY sample, including the last MCU of each frame.
    delta = [abs(x-y) for x, y in zip(data, ref)]
    assert max(delta) <= 1, (pix, max(delta))
    return data, ref, max(delta)


def check(directory):
    src, jpg, raw = [directory / name for name in ("in", "image.mjpg", "out")]
    rng = random.Random(19)
    worst = 0
    streams = 0
    for pix, h, v in [("gray", 0, 0), ("yuvj420p", 2, 2),
                      ("yuvj422p", 2, 1), ("yuvj444p", 1, 1)]:
        for w, b, quality in [(1, 1, 1), (17, 9, 50), (33, 31, 87), (32, 32, 100)]:
            n = w*b + (2*((w+h-1)//h)*((b+v-1)//v) if h else 0)
            src.write_bytes(rng.randbytes(n) + bytes(n) + bytes([255])*n)
            results = []
            for mode in ("baseline", "progressive"):
                run(BIN / "jpeg_encode", src, jpg, str(w), str(b), pix, str(quality), mode)
                data, ref, delta = compare(jpg, raw, pix, 3*n, 3)
                if quality == 1:
                    # For a black block Q00=255, DC=-4 restores 128-1020/8 = 0.5.
                    assert data[n:2*n] == bytes([1])*n
                if quality == 100:
                    assert data[n:] == src.read_bytes()[n:]
                results.append((data, ref))
                worst = max(worst, delta)
                streams += 1
                jpg.unlink()
            assert results[0] == results[1], (pix, w, b)
        if pix == "gray":
            continue
        for w, b, q, table in [(98, 86, 2, "optimal"), (176, 112, 17, "default"),
                               (64, 48, 5, "optimal")]:
            n = w*b + 2*(w//h)*(b//v)
            run(*FF, "-f", "lavfi", "-i", f"testsrc2=s={w}x{b}", "-frames:v", "4",
                "-c:v", "mjpeg", "-q:v", str(q), "-huffman", table, "-pix_fmt", pix,
                "-threads", "2", "-f", "mjpeg", jpg)
            _, _, delta = compare(jpg, raw, pix, 4*n, 4)
            streams += 1
            worst = max(worst, delta)
            jpg.unlink()
    for bad in (b"", b"\xff\xd8\xff\xd9", b"\xff\xd8\xff\xdb\x00\x01"):
        src.write_bytes(bad)
        p = subprocess.run([BIN / "jpeg_decode", src, raw], capture_output=True, timeout=10)
        assert p.returncode == 1 and b"invalid_bitstream" in p.stderr and not raw.exists()
    print(f"JPEG: {streams} streams, maximum sample difference {worst}, 3 malformed inputs rejected")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "jpeg_encode",
                    "--example", "jpeg_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
