"""Generate VP9 streams and compare every sample with the native ffmpeg decoder."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
from movies import RATE, SIZE, check, check_black, check_colors, check_refused, check_sizes, decoded, program, shown

PROGRAM = ROOT / "target/release/examples" / ("vp9_decode.exe" if os.name == "nt" else "vp9_decode")
FF = ["ffmpeg", "-nostdin", "-loglevel", "error", "-y"]


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True, timeout=90).stdout


def compare(directory, name, source, pix, count, quality, options):
    stream = directory / (name + ".ivf")
    output = directory / (name + ".raw")
    encode = [*FF, "-f", "lavfi", "-i", source, "-frames:v", str(count), "-pix_fmt", pix,
        "-c:v", "libvpx-vp9", "-cpu-used", "5", "-threads", "4", "-b:v", "0",
        "-crf", str(quality), "-lossless", str(int(quality == 0)), *options]
    if name == "compound":
        encode += ["-passlogfile", directory / "pass"]
        for number in ("1", "2"):
            run(*encode, "-pass", number, stream)
    else:
        run(*encode, stream)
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


def redisplay(directory):
    # A key refreshes all eight slots. Request two copies of the first
    # picture in the same superframe, through different slots.
    data = (directory / "odd.ivf").read_bytes()
    key = data[44:]
    assert len(key) == int.from_bytes(data[32:36], "little")
    marker = b"\xca"
    packet = key + b"\x88\x8f" + marker + len(key).to_bytes(2, "little") + b"\1\0\1\0" + marker
    stream = directory / "redisplay.ivf"
    stream.write_bytes(data[:32] + len(packet).to_bytes(4, "little") + data[36:44] + packet)
    output = directory / "redisplay.raw"
    run(PROGRAM, stream, output)
    assert output.read_bytes() == 3 * (directory / "odd.raw").read_bytes()
    print("ok redisplay")


def damaged(directory):
    data = (directory / "odd.ivf").read_bytes()
    stream = directory / "bad.ivf"
    output = directory / "kept.raw"
    output.write_bytes(b"old")
    for broken in (data[:43], data[:-1], data[:44] + b"\0" + data[45:],
                   data[:32] + b"\xff" * 4 + data[36:], data[:-1] + b"\xdf"):
        stream.write_bytes(broken)
        result = subprocess.run([PROGRAM, stream, output], capture_output=True, timeout=10)
        assert result.returncode != 0
        error = json.loads(result.stderr)["error"]
        assert error["code"] == "invalid_bitstream" and error["message"]
        assert output.read_bytes() == b"old"
    print("ok damaged")


def programs(directory):
    """frame, black and convert on movies with VP9."""
    w, h = SIZE
    moving = f"testsrc2=size={w}x{h}:rate={RATE}:duration=2"

    def make(name, source, pix, *options):
        run(*FF, "-f", "lavfi", "-i", source, "-pix_fmt", pix, "-c:v", "libvpx-vp9", "-cpu-used", "5", "-g", "20",
            "-b:v", "0", "-crf", "20", *options, directory / name)
        return directory / name

    def copy(source, name, *front):
        run(*FF, *front, "-i", source, "-c", "copy", directory / name)
        return directory / name

    # Chunks contain pictures that are not shown, which later ones refer to.
    plain = make("plain.webm", moving, "yuv420p", "-auto-alt-ref", "1", "-lag-in-frames", "19")
    movies = {
        plain: 8,
        make("ten.mp4", moving, "yuv420p10le", "-auto-alt-ref", "1", "-lag-in-frames", "19"): 10,
        make("twelve.mkv", moving, "yuv420p12le"): 12,
        make("simple.webm", moving, "yuv420p", "-error-resilient", "1", "-lag-in-frames", "0"): 8,
        copy(plain, "copied.mp4"): 8,
        # An edit list hides what stands in front of 0.9 s.
        copy(directory / "copied.mp4", "hidden.mp4", "-ss", "0.9"): 8,
    }
    check(movies, "vp9", directory)
    check_black(lambda source: make("dark.mp4", source, "yuv420p10le", "-lossless", "1", "-crf", "0", "-g", "30"))
    for pix in ("yuv422p10le", "yuv444p"):
        check_colors(make("rich.mkv", moving, pix), directory)
    check_colors(make("rich.mkv", moving, "gbrp", "-crf", "0", "-lossless", "1"), directory)
    check_refused(make("rich.mkv", moving, "yuv440p"), "unsupported_codec", directory, "frame", "black", "convert")
    check_sizes(plain, make("large.webm", "testsrc2=size=192x112:rate=30:duration=1", "yuv420p"), directory)
    layers(directory)


def layers(directory):
    """A chunk can have the same picture in several sizes, each of them shown. The last
    one is the picture of the movie."""
    name = lambda size: directory / f"layer{size}.ivf"
    for size in (64, 128):
        run(*FF, "-f", "lavfi", "-i", f"testsrc2=size={size}x{size * 3 // 4}:rate=30:duration=1", "-pix_fmt", "yuv420p",
            "-c:v", "libvpx-vp9", "-g", "1", "-b:v", "0", "-crf", "20", name(size))

    def chunks(path):
        data, at = path.read_bytes(), 32
        while at < len(data):
            size = int.from_bytes(data[at:at + 4], "little")
            yield data[at:at + 12], data[at + 12:at + 12 + size]
            at += 12 + size
    stream = bytearray(name(128).read_bytes()[:32])
    for (_, small), (head, large) in zip(chunks(name(64)), chunks(name(128))):
        index = b"\xd1" + b"".join(len(part).to_bytes(3, "little") for part in (small, large)) + b"\xd1"
        whole = small + large + index
        stream += len(whole).to_bytes(4, "little") + head[4:] + whole
    (directory / "both.ivf").write_bytes(stream)
    run(*FF, "-i", directory / "both.ivf", "-c", "copy", directory / "both.webm")
    png = directory / "frame.png"
    picture = decoded(name(128), "yuv420p")[14 * 128 * 96 * 3 // 2:][:128 * 96 * 3 // 2]
    program("frame", directory / "both.webm", "--time", "0.48", "--output", png, "--overwrite")
    if decoded(png, "rgb24") != shown(picture, 8):
        raise AssertionError("not the last picture of the chunk")
    print("[OK] programs: several sizes in one chunk")


def main():
    subprocess.run(["cargo", "build", "--release", "--bins", "--example", "vp9_decode"], cwd=ROOT, check=True)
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
        redisplay(directory)
        damaged(directory)
        compare(directory, "tiles", "testsrc2=s=578x258:r=20", "yuv420p", 20, 25,
                ["-frame-parallel", "0", "-tile-columns", "1", "-tile-rows", "2",
                 "-aq-mode", "1", "-sharpness", "7"])
        compare(directory, "resilient", "testsrc2=s=1026x178:r=20,format=yuv420p10le",
                "yuv420p10le", 20, 25, ["-tile-columns", "2", "-tile-rows", "1",
                                       "-error-resilient", "1", "-aq-mode", "3"])
        compare(directory, "compound", "testsrc2=s=384x216:r=20", "yuv420p", 32, 25,
                ["-cpu-used", "3", "-threads", "2", "-b:v", "300k",
                 "-lag-in-frames", "15", "-auto-alt-ref", "1", "-frame-parallel", "0"])
        for size, pix, opts in [
            ("143x97", "yuv444p12le", ["-color_range", "pc", "-frame-parallel", "0"]),
            ("137x116", "yuv440p10le", ["-frame-parallel", "0"]),
            ("134x119", "yuv422p10le", ["-frame-parallel", "0"]),
            ("145x141", "gbrp", ["-colorspace", "rgb", "-color_range", "pc"]),
        ]:
            compare(directory, "profile-" + pix, f"testsrc2=s={size}:r=20,format={pix}",
                    pix, 20, 25, opts)
        compare(directory, "empty-rows", "testsrc2=s=2x2:r=20", "yuv420p", 20, 25,
                ["-tile-rows", "2"])
        programs(directory)


if __name__ == "__main__":
    main()
