#!/usr/bin/env python3
"""Other decoders have to show the pictures that the H.264 encoder states.

ffmpeg makes raw pictures, examples/h264_encode.rs encodes them with the
encoder of src/h264_encode.rs and reads the stream back with OMVA's decoder.
ffmpeg decodes the same stream without a message, and every sample has to be
the same. What the stream says about itself is read with ffprobe.

    python3 tests/encode/run_tests.py            # all cases
    python3 tests/encode/run_tests.py -k noise   # cases whose name contains "noise"

A decoder that does not derive from ffmpeg can take ffmpeg's place in the
comparison, for example OMVA_DECODER=libopenh264 with an ffmpeg that has it.

Exit status: 0 all cases passed, 1 at least one failed, 2 a tool is missing.
"""
import argparse
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
ENCODER = os.path.join(ROOT, "target", "release", "examples", "h264_encode")

MOVING = "testsrc2=size={size}:rate=30"
ZOOM = "mandelbrot=size={size}:rate=30:end_scale=0.05:start_scale=1.2"
NOISE = "nullsrc=size={size}:rate=30,format=yuv420p,noise=alls=100:allf=t"
CUTS = "testsrc2=size={size}:rate=30,hue=h=120*floor(t*3):b=2*mod(floor(t*3)\\,2)"
FADE = "testsrc2=size={size}:rate=30,fade=in:0:12"
BLACK = "color=black:size={size}:rate=30"

# name: source, size, pictures, qp, key interval
CASES = {
    **{f"moving qp {qp}": (MOVING, "320x240", 12, qp, 250) for qp in (0, 1, 10, 18, 23, 28, 37, 51)},
    **{f"zoom qp {qp}": (ZOOM, "352x288", 10, qp, 250) for qp in (12, 24, 36)},
    # No prediction helps, and at the finest steps macroblocks are written as they are.
    **{f"noise qp {qp}": (NOISE, "176x144", 6, qp, 250) for qp in (0, 4, 12, 26, 51)},
    "every picture a key frame": (MOVING, "320x240", 8, 26, 1),
    "many key frames": (CUTS, "320x240", 24, 26, 5),
    "fade": (FADE, "320x240", 14, 26, 250),
    "nothing but black": (BLACK, "320x240", 20, 26, 250),
    # frame_num has 4 bits and starts again after 16 pictures.
    "long section": (MOVING, "160x96", 70, 30, 250),
    "cropped to the right and below": (MOVING, "322x182", 8, 24, 4),
    "cropped to two samples": (MOVING, "34x18", 8, 24, 4),
    "one macroblock": (MOVING, "16x16", 20, 20, 7),
    "smallest": ("color=gray:size={size}:rate=30", "2x2", 5, 20, 3),
    "wide": (ZOOM, "2048x32", 5, 24, 250),
    "high": (ZOOM, "32x2048", 5, 24, 250),
    "1080p": (ZOOM, "1920x1080", 3, 26, 250),
}


def run(*command):
    return subprocess.run(command, capture_output=True, timeout=300)


def first_difference(ours, theirs, size):
    if len(ours) != len(theirs):
        return f"{len(theirs) / size:g} pictures instead of {len(ours) / size:g}"
    at = next(i for i, (a, b) in enumerate(zip(ours, theirs)) if a != b)
    return f"picture {at // size} differs from sample {at % size} on: {theirs[at]} instead of {ours[at]}"


def check(work, name):
    """Returns what is wrong with a case, and its size."""
    source, size, count, qp, interval = CASES[name]
    width, height = map(int, size.split("x"))
    path = os.path.join(work, name.replace(" ", "-"))
    made = run("ffmpeg", "-v", "error", "-f", "lavfi", "-i", source.format(size=size), "-frames:v", str(count),
               "-pix_fmt", "yuv420p", "-f", "rawvideo", path + ".yuv")
    if made.returncode:
        return "ffmpeg made no pictures: " + made.stderr.decode()[-300:], 0
    encoded = run(ENCODER, path + ".yuv", str(width), str(height), "30/1", str(qp), str(interval), path + ".264", path + ".own")
    if encoded.returncode:
        return "the encoder: " + encoded.stderr.decode()[-300:], 0
    with open(path + ".own", "rb") as f:
        own = f.read()
    decoder = os.environ.get("OMVA_DECODER")
    decoded = run("ffmpeg", "-v", "warning", "-xerror", *(["-c:v", decoder] if decoder else []), "-i", path + ".264",
                  "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    if decoded.returncode or decoded.stderr:
        return "the decoder: " + decoded.stderr.decode()[-300:], 0
    if decoded.stdout != own:
        return first_difference(own, decoded.stdout, width * height * 3 // 2), 0

    report = json.loads(run("ffprobe", "-v", "error", "-show_streams", "-show_entries", "packet=flags", "-of", "json",
                            path + ".264").stdout)
    stream = report["streams"][0]
    stated = [stream[key] for key in ("profile", "width", "height", "has_b_frames")]
    if stated != ["Main", width, height, 0]:
        return f"the stream states {stated}", 0
    keys = [i for i, packet in enumerate(report["packets"]) if "K" in packet["flags"]]
    if keys != list(range(0, count, interval)):
        return f"key frames at {keys}", 0
    return None, os.path.getsize(path + ".264")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("-k", default="", help="only cases whose name contains this")
    chosen = [name for name in CASES if parser.parse_args().k in name]
    for tool in ("cargo", "ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            print(f"{tool} is missing")
            return 2
    built = run("cargo", "build", "--release", "--quiet", "--example", "h264_encode", "--manifest-path", os.path.join(ROOT, "Cargo.toml"))
    if built.returncode:
        print(built.stderr.decode())
        return 2
    failed = 0
    with tempfile.TemporaryDirectory() as work, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for name, (problem, size) in zip(chosen, pool.map(lambda name: check(work, name), chosen)):
            print(f"FAIL {name}: {problem}" if problem else f"ok   {name}: {size} bytes", flush=True)
            failed += problem is not None
    print(f"{len(chosen) - failed} of {len(chosen)} cases passed")
    return 1 if failed or not chosen else 0


if __name__ == "__main__":
    sys.exit(main())
