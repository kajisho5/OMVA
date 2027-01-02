"""Independent JPEG and elementary Motion JPEG checks using synthetic inputs."""
import random
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
sys.path.insert(0, str(ROOT / "tests"))
import movies  # noqa: E402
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


def programs(d):
    """convert, frame and faults on Motion JPEG."""
    size = (129, 97)

    def make(name, *options, size=size, pix="yuvj420p"):
        # testsrc2 makes even sizes of odd ones.
        run(*FF, "-y", "-f", "lavfi", "-i", f"testsrc=size={size[0]}x{size[1]}:rate=10:duration=1", "-pix_fmt", pix,
            "-c:v", "mjpeg", "-q:v", "2", *options, d / name)
        return d / name

    # An odd size: each second sample of luma has one of colour, and so has the last.
    for pix in ("yuvj420p", "yuvj422p", "yuvj444p"):
        odd, out = make("odd.mov", pix=pix), d / "even.mp4"
        movies.program("convert", odd, "--size", "192x144", "--qp", "6", "--output", out, "--overwrite")
        assert movies.run("ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0", odd).strip() == b"129,97"
        want = movies.decoded(odd, "yuv420p", "-vf", "scale=192:144:flags=lanczos:in_range=full:out_range=full,format=yuv420p")
        found = movies.decoded(out, "yuv420p")
        # ffmpeg stretches the 65 samples of colour over the width of 64.5 of them, so it drifts
        # away from luma towards the right and the bottom. Near the left and the top both agree.
        n = 192 * 144
        for first, wide, high, limit in ((0, 192, 144, 2), (n, 96, 72, 300), (n * 5 // 4, 96, 72, 300)):
            part = [b"".join(plane[first + y * wide:][:wide // 4] for y in range(high // 4)) for plane in (found, want)]
            error = movies.difference(*part)
            assert error < limit, (pix, first, error)

    # A box around the pictures says BT.709, but JPEG is BT.601 with full range. What the new
    # stream states is what the new box states.
    for name in ("stated.mov", "stated.mp4"):
        stated, out = make(name, "-vf", "setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=pc"), d / ("new-" + name)
        stream = d / "stream.h264"
        movies.program("convert", stated, "--size", "64x48", "--qp", "20", "--output", out, "--overwrite")
        run(*FF, "-y", "-i", out, "-c", "copy", "-f", "h264", stream)
        lines = [movies.run("ffprobe", "-v", "error", "-show_entries", "stream=color_space,color_range", "-of", "csv=p=0", path).strip()
                 for path in (stream, out)]
        assert lines[0] == lines[1] and lines[0].startswith(b"pc,"), (name, lines)
        data = out.read_bytes()
        if b"colr" in data:
            box = data[data.index(b"colr") + 4:]
            assert box[8:10] in (b"\0\5", b"\0\6") and (box[:4] == b"nclc" or box[10] & 0x80), (name, box[:11])

    # Half of the rows are only one field.
    half = bytearray(make("half.mov", size=(128, 96)).read_bytes())
    at = half.index(b"jpeg", half.index(b"stsd")) + 4 + 26
    assert int.from_bytes(half[at:at + 2], "big") == 96
    half[at:at + 2] = (2 * 96).to_bytes(2, "big")
    (d / "half.mov").write_bytes(half)
    movies.check_refused(d / "half.mov", "interlaced_not_supported", d, "frame", "black", "convert")
    print("[OK] programs: odd sizes, the colours stated, and a single field")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--bins", "--example", "jpeg_encode",
                    "--example", "jpeg_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
        programs(Path(tmp))
