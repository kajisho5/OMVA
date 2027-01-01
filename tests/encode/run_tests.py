#!/usr/bin/env python3
"""Other decoders have to show and play what the encoders of H.264 and AAC state.

ffmpeg makes raw pictures and samples, examples/h264_encode.rs and
examples/aac_encode.rs encode them with the encoders of src/h264_encode.rs and
src/aac_encode.rs and read the stream back with OMVA's decoders. ffmpeg decodes
the same stream without a message. Every sample of a picture has to be the
same, and every sample of sound but for the rounding of its calculation. What
the stream says about itself is read with ffprobe.

    python3 tests/encode/run_tests.py            # all cases
    python3 tests/encode/run_tests.py -k noise   # cases whose name contains "noise"

A decoder that does not derive from ffmpeg can take ffmpeg's place in the
comparison of pictures, for example OMVA_DECODER=libopenh264 with an ffmpeg
that has it.

Exit status: 0 all cases passed, 1 at least one failed, 2 a tool is missing.
"""
import argparse
import array
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
PICTURES, SOUND = (os.path.join(ROOT, "target", "release", "examples", name) for name in ("h264_encode", "aac_encode"))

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
    # frame_num starts again after 16 reference pictures, and pic_order_cnt_lsb after 128
    # pictures.
    "long section": (MOVING, "160x96", 290, 30, 300),
    # The last group before a key frame can have any length.
    **{f"{interval} pictures from key frame to key frame": (MOVING, "96x64", 3 * interval, 28, interval)
       for interval in (2, 3, 4, 6, 9, 12, 17, 18, 30)},
    "cropped to the right and below": (MOVING, "322x182", 8, 24, 4),
    "cropped to two samples": (MOVING, "34x18", 8, 24, 4),
    "one macroblock": (MOVING, "16x16", 20, 20, 7),
    "smallest": ("color=gray:size={size}:rate=30", "2x2", 5, 20, 3),
    "wide": (ZOOM, "2048x32", 5, 24, 250),
    "high": (ZOOM, "32x2048", 5, 24, 250),
    "1080p": (ZOOM, "1920x1080", 3, 26, 250),
}

# How many pictures a decoder has to have before it can show the first one. The level that
# these sizes need has room for four reference pictures.
HELD_BACK = {"1920x1080": 3}

# With two channels, the second one is the first one a little later and quieter.
TONES = "0.3*sin(880*PI*t)+0.2*sin(2*PI*3001*t)+0.05*sin(2*PI*50*t*(1+t))"
HISS = "0.5*(2*random(0)-1)"
CLICKS = "0.9*sin(6000*PI*t)*lt(mod(t,0.21),0.002)"
CHANGES = "if(lt(mod(t,0.4),0.2),0.6*sin(600*PI*t),0.0005*(2*random(0)-1))"
LOUD = "1.5*sin(200*PI*t)"

# name: samples, sample rate, channels, bits per second, how many samples
SOUND_CASES = {
    **{f"sound at {rate} Hz": (TONES, rate, 1 + i % 2, rate * (1 + i % 2), 30000)
       for i, rate in enumerate((96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000))},
    **{f"tones, {rate} bit/s": (TONES, 48000, 2, rate, 48000) for rate in (10000, 32000, 128000, 320000, 576000)},
    **{f"hiss, {rate} bit/s": (HISS, 44100, 2, rate, 44100) for rate in (10000, 64000, 256000, 529200)},
    **{f"clicks, {rate} bit/s": (CLICKS, 48000, 2, rate, 48000) for rate in (24000, 128000, 400000)},
    "one channel of clicks": (CLICKS, 32000, 1, 48000, 32000),
    "loud and quiet in turn": (CHANGES, 48000, 2, 96000, 96000),
    "beyond full scale": (LOUD, 48000, 1, 64000, 20000),
    "silence": ("0", 48000, 2, 128000, 20000),
    **{f"{count} samples of sound": (TONES, 48000, 2, 128000, count) for count in (1, 1023, 1024, 1025)},
}


def run(*command):
    return subprocess.run(command, capture_output=True, timeout=300)


def first_difference(ours, theirs, size):
    if len(ours) != len(theirs):
        return f"{len(theirs) / size:g} pictures instead of {len(ours) / size:g}"
    at = next(i for i, (a, b) in enumerate(zip(ours, theirs)) if a != b)
    return f"picture {at // size} differs from sample {at % size} on: {theirs[at]} instead of {ours[at]}"


def check_sound(work, name):
    """The same as `check` for sound."""
    source, rate, channels, bit_rate, count = SOUND_CASES[name]
    path = os.path.join(work, name.replace(" ", "-").replace("/", "-"))
    delayed = "" if channels == 1 else ",asplit[a][b];[b]adelay=17S,volume=0.7[c];[a][c]amerge"
    made = run("ffmpeg", "-v", "error", "-filter_complex", f"aevalsrc='{source}':s={rate}{delayed},atrim=end_sample={count}",
               "-f", "f32le", path + ".f32")
    if made.returncode:
        return "ffmpeg made no samples: " + made.stderr.decode()[-300:], 0
    if os.path.getsize(path + ".f32") != 4 * channels * count:
        return "ffmpeg made another number of samples", 0
    encoded = run(SOUND, path + ".f32", str(rate), str(channels), str(bit_rate), path + ".aac", path + ".own")
    if encoded.returncode:
        return "the encoder: " + encoded.stderr.decode()[-300:], 0
    # A warning would only say that such a file does not state its length.
    decoded = run("ffmpeg", "-v", "error", "-xerror", "-f", "aac", "-i", path + ".aac", "-f", "f32le", "-")
    if decoded.returncode or decoded.stderr:
        return "the decoder: " + decoded.stderr.decode()[-300:], 0
    with open(path + ".own", "rb") as f:
        own = array.array("f", f.read())
    theirs = array.array("f", decoded.stdout)
    # One frame lies in front of the sound, and the last one is filled up.
    frames = -(-count // 1024) + 1
    if len(own) != frames * 1024 * channels or len(theirs) != len(own):
        return f"{len(own)} and {len(theirs)} samples instead of {frames} frames", 0
    largest = max(1.0, max(map(abs, own)))
    difference = max(abs(a - b) for a, b in zip(own, theirs))
    if difference > 2e-6 * largest:
        return f"the samples differ by up to {difference}", 0

    stream = json.loads(run("ffprobe", "-v", "error", "-f", "aac", "-show_streams", "-of", "json", path + ".aac").stdout)["streams"][0]
    stated = [stream[key] for key in ("codec_name", "profile", "sample_rate", "channels")]
    if stated != ["aac", "LC", str(rate), channels]:
        return f"the stream states {stated}", 0
    size = os.path.getsize(path + ".aac") - 7 * frames
    # What a decoder can hold in advance may be used on top of the rate.
    if size * 8 > bit_rate * frames * 1024 / rate + 6144 * channels:
        return f"{size} bytes are more than the bit rate allows", 0
    return None, size


def check(work, name):
    """Returns what is wrong with a case, and its size."""
    if name in SOUND_CASES:
        return check_sound(work, name)
    source, size, count, qp, interval = CASES[name]
    width, height = map(int, size.split("x"))
    path = os.path.join(work, name.replace(" ", "-"))
    made = run("ffmpeg", "-v", "error", "-f", "lavfi", "-i", source.format(size=size), "-frames:v", str(count),
               "-pix_fmt", "yuv420p", "-f", "rawvideo", path + ".yuv")
    if made.returncode:
        return "ffmpeg made no pictures: " + made.stderr.decode()[-300:], 0
    encoded = run(PICTURES, path + ".yuv", str(width), str(height), "30/1", str(qp), str(interval), path + ".264", path + ".own")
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
    # How many pictures a decoder has to hold back depends on how many it can.
    if stated != ["Main", width, height, HELD_BACK.get(size, 4)]:
        return f"the stream states {stated}", 0
    keys = [i for i, packet in enumerate(report["packets"]) if "K" in packet["flags"]]
    if keys != list(range(0, count, interval)):
        return f"key frames at {keys}", 0
    return None, os.path.getsize(path + ".264")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("-k", default="", help="only cases whose name contains this")
    chosen = [name for name in [*CASES, *SOUND_CASES] if parser.parse_args().k in name]
    for tool in ("cargo", "ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            print(f"{tool} is missing")
            return 2
    built = run("cargo", "build", "--release", "--quiet", "--example", "h264_encode", "--example", "aac_encode",
                "--manifest-path", os.path.join(ROOT, "Cargo.toml"))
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
