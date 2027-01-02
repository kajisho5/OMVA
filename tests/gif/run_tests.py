"""Synthetic GIF87a/89a streams, including moving rectangles and transparency."""
import random
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
sys.path.insert(0, str(ROOT / "tests"))
import movies  # noqa: E402
FF = ["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-y"]


def run(*args):
    return subprocess.check_output(args, timeout=40)


def visible(raw):
    # Invisible RGB is unspecified when the transparency index is used.
    data = bytearray(raw)
    for i in range(0, len(data), 4):
        if not data[i+3]:
            data[i:i+3] = bytes(3)
    return data


def verify(folder):
    raw, src, out = folder/"in.rgba", folder/"test.gif", folder/"out.rgba"
    rng = random.Random(89)

    def compare(label, expected=None):
        run(BIN/"gif_decode", src, out)
        got = out.read_bytes()
        ref = run(*FF, "-ignore_loop", "1", "-i", src, "-fps_mode", "passthrough",
                  "-pix_fmt", "rgba", "-f", "rawvideo", "-")
        assert visible(ref) == got, (label, len(got), len(ref))
        if expected is not None:
            assert got == visible(expected), label

    for k, (w,h) in enumerate([(1,1),(2,3),(11,7),(16,16),(41,37),(131,53),(320,181)]):
        for mode in range(5):
            frames = 1 if mode == 0 else 4
            data = bytearray()
            for t in range(frames):
                for i in range(w*h):
                    x, y = i%w, i//w
                    v = (x+y+t)%256
                    if mode == 0:
                        data.extend([v,255-v,v,255])
                    elif mode == 1:
                        data.extend([255 if x == t else 0, y%4, 0, 255])
                    elif mode == 2:
                        data.extend([x%8,y%8,55,255 if (x+y+t)%3 else 0])
                    elif mode == 3:
                        data.extend(rng.randbytes(3))
                        data.append(255)
                    else:
                        data.extend([i%256,0,1,255 if not t or i%2 else 0])
            raw.write_bytes(data)
            run(BIN/"gif_encode", raw, src, str(w), str(h), *(["4"] if frames > 1 else []))
            compare((k,mode,"writer"), data if mode != 3 else None)
            opts = ["-f", "rawvideo", "-pix_fmt", "rgba", "-s", f"{w}x{h}", "-i", raw]
            run(*FF, *opts, "-pix_fmt", ["rgb8","bgr8","gray"][mode%3],
                "-gifflags", "+offsetting+transdiff" if k%2 else "0", src)
            compare((k,mode,"external"))
    print("70 GIF comparisons passed")


def programs(d):
    """GIF files as movies."""
    source = ["-f", "lavfi", "-i", "testsrc=size=64x48:rate=10:duration=1.2"]
    smooth = ["-f", "lavfi", "-i", "testsrc2=size=128x96:rate=10:duration=0.5"]
    plain, one, src = d / "plain.gif", d / "one.gif", d / "made.gif"
    run(*FF, *source, plain)
    run(*FF, *source, "-frames:v", "1", one)
    tenths = [i / 10 for i in range(13)]
    report = movies.check_pixels(plain, "gif", d, (64, 48), tenths)
    assert report["format"]["format_name"] == "gif" and report["format"]["left_out"] == ["repetition without end"], report
    report = movies.check_pixels(one, "gif", d, (64, 48), None)
    assert "left_out" not in report["format"], report
    movies.check_no_copy(plain, d)
    run(*FF, *smooth, src)
    # Dots of the few colours of a palette stand for the others, so colours change from pixel to pixel.
    movies.check_converted(src, d, (128, 96), 20)
    assert movies.program("black", plain)["summary"]["segment_count"] == 0

    # Pieces of pictures, and what happens to them afterwards (0-3), with all the pixels known.
    red, green, blue, none = bytes([255,0,0,255]), bytes([0,255,0,255]), bytes([0,0,255,255]), bytes(4)
    def made(pieces, loops=b"", end=b"\x3b"):
        data = b"GIF89a" + struct.pack("<HHBBB", 3, 1, 0x81, 0, 0) + bytes([255,0,0, 0,255,0, 0,0,255, 9,9,9]) + loops
        for x, colors, disposal, delay in pieces:
            codes, bits = [4, *colors[:1], *(c for c in colors[1:] for c in (4, c)), 5], 0
            for i, code in enumerate(codes): bits |= code << 3 * i
            packed = bits.to_bytes((3 * len(codes) + 7) // 8, "little")
            data += b"\x21\xf9\x04" + struct.pack("<BHBB", disposal << 2 | 1, delay, 3, 0)
            data += b"\x2c" + struct.pack("<HHHHB", x, 0, len(colors), 1, 0) + b"\x02" + bytes([len(packed)]) + packed + b"\0"
        src.write_bytes(data + end)
    made([(0, [0,0,0], 1, 20), (1, [1,1], 3, 0), (0, [3,2], 2, 1), (2, [3], 1, 2)])
    wanted = red*3 + red + green*2 + red + blue + red + none*2 + red
    report = movies.check_pixels(src, "gif", d, (3, 1), [0, .2, .3, .4, .42], wanted)
    assert report["format"]["left_out"] == ["durations of 0.01 s or less, for which 0.1 s count"], report
    made([(0, [3, 3, 1], 1, 100)] * 3)
    movies.check_transparent(src, d, is_large=False)
    made([(0, [0,1,2], 1, 20), (0, [2,1,0], 3, 20), (0, [3,3,1], 1, 20)], b"\x21\xff\x0bNETSCAPE2.0\x03\x01\x05\0\0", b"\x3bjunk")
    wanted = red + green + blue + blue + green + red + red + green + green
    report = movies.check_pixels(src, "gif", d, (3, 1), [0, .2, .4, .6], wanted)
    assert report["format"]["left_out"] == ["repetition (5 times)"] and report["format"]["unrecognized_bytes"] == 4, report
    # The 12th byte says how wide a pixel is: (113 + 15) / 64 = 2 times its height.
    data = bytearray(src.read_bytes())
    data[12] = 113
    src.write_bytes(data)
    stream = movies.program("probe", src)["streams"][0]
    assert (stream["width"], stream["display_width"], stream["display_height"]) == (3, 6, 1), stream
    made([(0, [0,1,2], 1, 20)], end=b"")
    movies.program("frame", src, "--output", d / "x.png", fails="truncated")
    print("[OK] programs: pictures, times, repetition, pieces and what happens to them, a file that is cut off")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--bins", "--example", "gif_encode",
                    "--example", "gif_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
        programs(Path(tmp))
