"""Synthetic GIF87a/89a streams, including moving rectangles and transparency."""
import random
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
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


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "gif_encode",
                    "--example", "gif_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
