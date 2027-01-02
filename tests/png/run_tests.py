"""Generated PNG/APNG checks, including two distinct animation layouts."""
import random
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
FF = ["ffmpeg", "-v", "error", "-nostdin", "-xerror"]


def run(*args):
    return subprocess.check_output(args, timeout=30)


def chunk(name, data):
    return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))


def synthetic(folder):
    signature = b"\x89PNG\r\n\x1a\n"
    end = chunk(b"IEND", b"")
    src, out = folder / "custom.png", folder / "custom.raw"

    def check(data, expected):
        src.write_bytes(data)
        p = subprocess.run([BIN / "png_decode", src, out], capture_output=True, timeout=10)
        if expected is None:
            assert p.returncode == 1 and b"invalid_bitstream" in p.stderr and not out.exists(), p
        else:
            assert p.returncode == 0 and out.read_bytes() == expected, p
            out.unlink()
        return p.stdout

    def header(w, h, depth, color):
        return signature + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, color, 0, 0, 0))

    # Match the four-bit key before expanding 7 to 119.
    prefix = header(3, 1, 4, 0) + chunk(b"tRNS", b"\0\x07")
    data = zlib.compress(b"\0\x78\x70")
    check(prefix + chunk(b"IDAT", data[:1]) + chunk(b"IDAT", data[1:]) + end,
          bytes([119]*3+[0]+[136]*3+[255]+[119]*3+[0]))
    check(prefix + chunk(b"IDAT", data[:-1]) + end, None)
    check(prefix + chunk(b"IDAT", data[:1]) + chunk(b"tEXt", b"x\0y")
          + chunk(b"IDAT", data[1:]) + end, None)

    # The default image is a poster. Frames exercise OVER, PREVIOUS,
    # BACKGROUND and SOURCE on a canvas two pixels wide.
    red, blue, clear = bytes([255,0,0,255]), bytes([0,0,255,255]), bytes(4)
    start = header(2, 1, 8, 6) + chunk(b"acTL", struct.pack(">II", 4, 3))
    start += chunk(b"IDAT", zlib.compress(b"\0" + blue*2))
    parts = []
    for i, (pos, samples, dispose, blend) in enumerate([
            (0, red*2, 0, 0), (1, blue[:3]+b"\x80", 2, 1),
            (0, blue, 1, 0), (1, clear, 0, 0)]):
        parts.append(chunk(b"fcTL", struct.pack(">IIIIIHHBB", 2*i, len(samples)//4, 1,
                                                pos, 0, i+1, 0, dispose, blend)))
        parts.append(chunk(b"fdAT", struct.pack(">I", 2*i+1)+zlib.compress(b"\0"+samples)))
    info = check(start + b"".join(parts) + end,
                 red*3 + bytes([127,0,128,255]) + blue + red + clear*2)
    assert b"frames=4 plays=Some(3) poster=true" in info and b"4/0" in info
    check(start + b"".join(parts[2:]) + end, None)
    check(start + b"".join(parts[:-2]) + end, None)
    check(start + b"".join(parts[:-1]) + end, None)


def verify(folder):
    src, raw, inp = folder / "a.png", folder / "out", folder / "in"
    rng = random.Random(12345)
    count = 0

    def compare(fmt, expected=None):
        nonlocal count
        run(BIN / "png_decode", src, raw)
        ref = run(*FF, "-i", src, "-pix_fmt", fmt, "-fps_mode", "passthrough", "-f", "rawvideo", "-")
        assert raw.read_bytes() == ref and (expected is None or expected == ref), (count, fmt)
        count += 1
        src.unlink()
        raw.unlink()

    for depth, fmt in [(8, "rgba"), (16, "rgba64be")]:
        for w, h, frames in [(1, 1, 1), (97, 75, 1), (320, 240, 1), (31, 19, 7)]:
            data = rng.randbytes(w*h*(depth//2)*frames)
            inp.write_bytes(data)
            run(BIN / "png_encode", inp, src, str(w), str(h), str(depth), *(["13"] if frames > 1 else []))
            compare(fmt, data)
    for i, pix in enumerate(["rgb24", "rgba", "gray", "ya8", "rgb48be", "rgba64be",
                            "gray16be", "ya16be", "pal8", "monob"]):
        run(*FF, "-f", "lavfi", "-i", "testsrc=s=83x71", "-c:v", "png", "-pix_fmt", pix,
            "-frames:v", "1", "-compression_level", str(i), "-pred", str(i%6), src)
        compare("rgba64be" if pix.endswith("be") else "rgba")
    for pix in ["rgba", "rgba64be"]:
        run(*FF, "-f", "lavfi", "-i", "testsrc2=s=96x52:r=12", "-pix_fmt", pix,
            "-frames:v", "6", "-c:v", "apng", "-plays", "2", "-f", "apng", src)
        if pix == "rgba64be":
            # ffmpeg 9.1 cannot decode its own 16-bit OVER frames.
            # Compare every frame directly with the uncompressed source.
            original = run(*FF, "-f", "lavfi", "-i", "testsrc2=s=96x52:r=12", "-pix_fmt", pix,
                           "-frames:v", "6", "-f", "rawvideo", "-")
            info = run(BIN / "png_decode", src, raw)
            assert raw.read_bytes() == original and info.count(b"1/12") == 6
            assert b"frames=6 plays=Some(2)" in info
        else:
            compare(pix)
    synthetic(folder)
    print(f"PNG: {count} exact cross-decoder streams, 16-bit OVER versus source, packed tRNS and APNG compositing checked")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "png_encode",
                    "--example", "png_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
