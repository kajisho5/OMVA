"""Synthetic RFC 9649 still and animation checks."""
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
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


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "webp_encode",
                    "--example", "webp_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
