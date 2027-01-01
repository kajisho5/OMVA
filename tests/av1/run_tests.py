"""Generate AV1 streams and compare every decoded sample with dav1d."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
PROGRAM = ROOT / "target/release/examples" / ("av1_decode.exe" if os.name == "nt" else "av1_decode")
FF = ["ffmpeg", "-nostdin", "-loglevel", "error", "-y"]


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True, timeout=90).stdout


def compare(directory, name, source, pix, options):
    stream = directory / (name + ".ivf")
    output = directory / (name + ".raw")
    run(*FF, "-f", "lavfi", "-i", source, "-pix_fmt", pix, *options, "-f", "ivf", stream)
    expected = run(*FF, "-c:v", "libdav1d", "-i", stream, "-pix_fmt", pix, "-f", "rawvideo", "-")
    if name.startswith("profile"):
        independent = run(*FF, "-c:v", "libaom-av1", "-i", stream, "-pix_fmt", pix, "-f", "rawvideo", "-")
        if independent != expected:
            raise AssertionError(f"{name} reference decoders disagree")
    run(PROGRAM, stream, output)
    actual = output.read_bytes()
    if not expected or actual != expected:
        first = next((i for i, (x, y) in enumerate(zip(expected, actual)) if x != y),
                     min(len(expected), len(actual)))
        raise AssertionError(f"{name} at byte {first}, lengths {len(actual)} and {len(expected)}")
    if name == "odd":
        label = f"{hashlib.md5(expected).hexdigest()}  odd.ivf-127x115-0001.i420"
        assert run(PROGRAM, "--md5", stream).decode().strip() == label
    print("ok", name)


def intra(directory):
    for name, pix, q, speed, size, args in [
        ("odd", "yuv420p", 27, 6, "testsrc2=size=130x118,crop=127:115:0:0:exact=1", []),
        ("matrix", "yuv420p10le", 27, 3, "testsrc2=size=256x192,format=yuv420p10le", ["enable-qm=1"]),
        ("lossless", "yuv444p12le", 0, 6, "testsrc2=size=128x96,format=yuv444p12le", []),
        ("palette", "yuv420p", 0, 4, "testsrc2=size=120x96", ["tune-content=screen"]),
        ("copy", "yuv420p", 19, 1, "testsrc2=size=126x92", ["tune-content=screen"]),
    ]:
        if name in ("palette", "copy"):
            size += ",format=yuv420p,loop=loop=200:size=1:start=0,tile=13x8,crop=768:384:0:0"
        options = ["-frames:v", "1", "-c:v", "libaom-av1", "-cpu-used", str(speed),
                   "-threads", "4", "-g", "120" if name == "copy" else "1",
                   "-crf", str(q), "-b:v", "0", "-enable-cdef", "0", "-enable-restoration", "0",
                   "-aom-params", ":".join(["loopfilter-control=0", *args])]
        if name == "copy":
            options += ["-enable-intrabc", "1"]
        compare(directory, name, size, pix, options)


def inter(directory):
    for name, pix, q, extra in [
        ("inter", "yuv420p", 0, ["-lag-in-frames", "0"]),
        ("compound", "yuv420p", 30, ["-lag-in-frames", "12"]),
        ("tiles", "yuv420p10le", 25, ["-lag-in-frames", "15", "-tiles", "2x2", "-aq-mode", "1"]),
    ]:
        options = ["-frames:v", "16", "-c:v", "libaom-av1", "-cpu-used", "3", "-threads", "4",
                   "-g", "60", "-crf", str(q), "-b:v", "0", "-enable-cdef", "0", "-enable-restoration",
                   "0", "-aom-params", "loopfilter-control=0", *extra]
        compare(directory, name, f"testsrc2=size=320x240,format={pix}", pix, options)


def filtered(directory):
    for name, pix, options in [
        ("grain", "yuv420p10le", ["-c:v", "libaom-av1", "-cpu-used", "6", "-aom-params", "film-grain-test=3"]),
        ("mono", "gray", ["-c:v", "libaom-av1", "-cpu-used", "5"]),
        ("deblock", "yuv420p", ["-c:v", "libaom-av1", "-cpu-used", "3", "-enable-cdef", "0",
                               "-enable-restoration", "0"]),
        ("restore", "yuv420p10le", ["-c:v", "libaom-av1", "-cpu-used", "3"]),
        ("upscale", "yuv420p", ["-c:v", "libsvtav1", "-preset", "6", "-svtav1-params",
                                "lp=3:superres-mode=1:superres-denom=12:superres-kf-denom=12"]),
    ]:
        compare(directory, name, f"testsrc2=size=320x240,format={pix}", pix,
                ["-frames:v", "6", "-threads", "4", *options])


def profiles(directory):
    for pix in ["yuv444p", "yuv444p10le", "yuv422p", "yuv422p10le", "yuv422p12le",
                "yuv420p12le", "yuv444p12le", "gray12le"]:
        source = f"testsrc2=size=130x118,format={pix},crop=127:115:0:0:exact=1"
        options = ["-frames:v", "8", "-c:v", "libaom-av1", "-cpu-used", "5",
                   "-threads", "3", "-g", "30", "-crf", "30", "-b:v", "0"]
        compare(directory, "profile-" + pix, source, pix, options)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "av1_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        intra(Path(tmp))
        inter(Path(tmp))
        filtered(Path(tmp))
        profiles(Path(tmp))
