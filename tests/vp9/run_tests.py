"""Generate VP9 streams and compare every sample with the native ffmpeg decoder."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
PROGRAM = ROOT / "target/release/examples" / ("vp9_decode.exe" if os.name == "nt" else "vp9_decode")
FF = ["ffmpeg", "-nostdin", "-loglevel", "error", "-y"]


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True, timeout=90).stdout


def compare(directory, name, source, pix, count, quality, options):
    stream = directory / (name + ".ivf")
    output = directory / (name + ".raw")
    run(*FF, "-f", "lavfi", "-i", source, "-frames:v", str(count), "-pix_fmt", pix,
        "-c:v", "libvpx-vp9", "-cpu-used", "5", "-threads", "4", "-b:v", "0",
        "-crf", str(quality), "-lossless", str(int(quality == 0)), *options, stream)
    expected = run(*FF, "-c:v", "vp9", "-i", stream, "-pix_fmt", pix, "-f", "rawvideo", "-")
    run(PROGRAM, stream, output)
    actual = output.read_bytes()
    if not expected or actual != expected:
        first = next((i for i, (x, y) in enumerate(zip(expected, actual)) if x != y),
                     min(len(expected), len(actual)))
        raise AssertionError(f"{name} at byte {first}, lengths {len(actual)} and {len(expected)}")
    if count == 1:
        assert run(PROGRAM, "--md5", stream).decode().split()[0] == hashlib.md5(expected).hexdigest()
    print("ok", name)


def main():
    subprocess.run(["cargo", "build", "--release", "--example", "vp9_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as temp:
        directory = Path(temp)
        for pix in ("yuv420p", "yuv420p10le", "yuv422p12le", "yuv444p"):
            compare(directory, "lossless-" + pix, f"testsrc2=s=210x158:r=4,format={pix}",
                    pix, 3, 0, ["-g", "1", "-tile-rows", "1"])
            compare(directory, "motion-" + pix, f"testsrc2=s=310x238:r=12,format={pix}",
                    pix, 18, 0, ["-tile-rows", "1", "-lag-in-frames", "0"])
            compare(directory, "key-" + pix, f"testsrc2=s=210x158:r=4,format={pix}",
                    pix, 3, 23, ["-g", "1", "-tile-rows", "1"])
            compare(directory, "filtered-" + pix, f"testsrc2=s=310x238:r=12,format={pix}",
                    pix, 18, 26, ["-tile-rows", "1", "-lag-in-frames", "0", "-cpu-used", "4"])
        compare(directory, "odd", "testsrc2=s=130x118,crop=127:115:0:0:exact=1",
                "yuv420p", 1, 0, ["-g", "1"])


if __name__ == "__main__":
    main()
