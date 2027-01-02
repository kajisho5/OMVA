"""Synthetic RFC 9649 still and animation checks."""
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
    return subprocess.check_output(args, timeout=45)


def convert(yuva, w, h):
    # Apply the same choice of nearest chroma and BT.601 rounding to
    # independently decoded Y, U, V and alpha planes.
    size = w*h
    stride = (w+1)//2
    plane = stride*((h+1)//2)
    assert len(yuva) == 2*(size+plane)
    out = bytearray()
    for i in range(size):
        c = size + i//w//2*stride + (i%w)//2
        u, v = yuva[c]-128, yuva[c+plane]-128
        y = (yuva[i]-16)*298
        out.extend(max(0, min(255, (k+128)//256)) for k in
                   (y+409*v, y-100*u-208*v, y+516*u))
        out.append(yuva[size+2*plane+i])
    return out


def verify(folder):
    raw, src, out = folder/"in.rgba", folder/"test.webp", folder/"out.rgba"
    rng = random.Random(9649)
    for k, (w, h) in enumerate([(1, 1), (2, 3), (9, 4), (16, 16), (23, 29),
                                 (45, 14), (87, 61), (256, 128), (383, 201)]):
        opts = ["-f", "rawvideo", "-pix_fmt", "rgba", "-s", f"{w}x{h}", "-i", raw]
        for mode in range(3):
            pixels = bytearray()
            for i in range(w*h):
                x, y = i % w, i // w
                if mode == 0:
                    pixels.extend([x%256, y%256, (x*y)%256, 255])
                elif mode == 1:
                    pixels.extend([0, (i%5)*50, 55, (x+y)%255+1])
                else:
                    pixels.extend(rng.randbytes(3))
                    pixels.append(rng.randrange(1, 256))
            raw.write_bytes(pixels)
            run(BIN/"webp_encode", raw, src, str(w), str(h))
            run(BIN/"webp_decode", src, out)
            assert out.read_bytes() == pixels, (w, h, mode, "round trip")
            assert run(*FF, "-i", src, "-pix_fmt", "rgba", "-f", "rawvideo", "-") == pixels
            run(*FF, *opts, "-c:v", "libwebp", "-lossless", "1", src)
            run(BIN/"webp_decode", src, out)
            assert out.read_bytes() == pixels, (w, h, mode, "VP8L")
            run(*FF, *opts, "-c:v", "libwebp", "-quality", str(10+k*10), src)
            run(BIN/"webp_decode", src, out)
            yuv = run(*FF, "-i", src, "-pix_fmt", "yuva420p", "-f", "rawvideo", "-")
            assert out.read_bytes() == convert(yuv, w, h), (w, h, mode, "VP8")
    for w,h in [(13,17), (96,48)]:
        pixels = bytes(v for t in range(5) for i in range(w*h)
                       for v in [255 if (i%w-t)%w < 5 else 10, (i//w)%256, 57, 255])
        raw.write_bytes(pixels)
        run(BIN/"webp_encode", raw, src, str(w), str(h), "40")
        run(BIN/"webp_decode", src, out)
        assert out.read_bytes() == pixels
        assert run(*FF, "-i", src, "-fps_mode", "passthrough", "-pix_fmt", "rgba",
                   "-f", "rawvideo", "-") == pixels
        run(*FF, "-f", "rawvideo", "-pix_fmt", "rgba", "-s", f"{w}x{h}", "-i", raw,
            "-c:v", "libwebp_anim", "-lossless", "1", src)
        run(BIN/"webp_decode", src, out)
        assert out.read_bytes() == pixels
    print("81 WebP stills and 4 animations passed")


def programs(d):
    """WebP files as movies and as pictures of frame."""
    source = ["-f", "lavfi", "-i", "testsrc=size=64x48:rate=10:duration=1.2"]
    smooth = ["-f", "lavfi", "-i", "testsrc2=size=128x96:rate=10:duration=0.5"]
    clear = ["-vf", "format=rgba,colorkey=black:0.1"]
    lossless = ["-c:v", "libwebp_anim", "-lossless", "1"]
    tenths = [i / 10 for i in range(13)]
    for name, more in (("plain", [*lossless, "-loop", "0"]), ("clear", [*clear, *lossless, "-loop", "3"])):
        path = d / f"{name}.webp"
        run(*FF, *source, *more, path)
        report = movies.check_pixels(path, "webp", d, (64, 48), tenths)
        wanted = {"plain": "repetition without end", "clear": "repetition (3 times)"}[name]
        assert report["format"]["format_name"] == "webp" and report["format"]["left_out"] == [wanted], report
        movies.check_no_copy(path, d)
    run(*FF, *smooth, *lossless, d / "smooth.webp")
    movies.check_converted(d / "smooth.webp", d, (128, 96))
    movies.program("convert", d / "clear.webp", "--qp", "10", "--output", d / "out.mp4", "--overwrite", fails="unsupported_format")

    # A single picture, with the data of VP8 and without loss, turned by its Exif.
    still = d / "still.webp"
    for more in (["-lossless", "1"], ["-q:v", "70"]):
        run(*FF, *source, "-frames:v", "1", "-c:v", "libwebp", *more, still)
        if more[0] == "-lossless":
            movies.check_pixels(still, "webp", d, (64, 48), None)
        else:
            movies.program("frame", still, "--output", d / "shown.png", "--overwrite")
            picture = movies.decoded(still, "yuv420p")
            y, u, v = picture[:64*48], picture[64*48:64*60], picture[64*60:]
            wide = lambda plane: bytes(plane[j//2*32 + i//2] for j in range(48) for i in range(64))
            # Each pixel takes the nearest sample of colour, as everywhere in frame (its specification, section 6).
            out, (a, b, c, e) = bytearray(), movies.BT601
            for one, two, three in zip(y, wide(u), wide(v)):
                luma, two, three = 298 * (one - 16) + 128, two - 128, three - 128
                out += bytes(min(255, max(0, s >> 8)) for s in (luma + a * three, luma - b * two - c * three, luma + e * two))
            assert movies.decoded(d / "shown.png", "rgb24") == out
    run(*FF, *source, "-frames:v", "1", "-c:v", "libwebp", "-lossless", "1", still)
    data = still.read_bytes()
    exif = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0"
    head = b"VP8X" + struct.pack("<IB3x", 10, 8) + struct.pack("<I", 63)[:3] + struct.pack("<I", 47)[:3]
    picture = data[data.index(b"VP8L"):]
    body = b"WEBP" + head + picture + b"EXIF" + struct.pack("<I", len(exif)) + exif
    turned = d / "turned.webp"
    turned.write_bytes(b"RIFF" + struct.pack("<I", len(body)) + body)
    report = movies.program("frame", turned, "--output", d / "shown.png", "--overwrite")["frame"]
    assert (report["width"], report["height"], report["rotation"], report["left_out"]) == (48, 64, 90, ["Exif"]), report
    assert movies.decoded(d / "shown.png", "rgb24") == movies.decoded(still, "rgb24", "-vf", "transpose=clock")

    # What frame writes, read by another decoder.
    for name in ("plain", "clear"):
        args = [d / f"{name}.webp", "--time", "0.75"]
        movies.program("frame", *args, "--output", d / "a.png", "--overwrite")
        report = movies.program("frame", *args, "--output", d / "a.webp", "--overwrite")["frame"]
        assert report["output_format"] == "webp"
        assert movies.same_pixels(movies.decoded(d / "a.webp", "rgba"), movies.decoded(d / "a.png", "rgba"))
    print("[OK] programs: animations, transparency, single pictures, Exif, and writing")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--bins", "--example", "webp_encode",
                    "--example", "webp_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
        programs(Path(tmp))
