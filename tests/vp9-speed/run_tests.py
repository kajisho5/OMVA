"""Compare native VP9 output with FFmpeg and, for lossless streams, the source."""
import array
import json
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
PROGRAM = TARGET / "release/examples" / ("vp9_speed.exe" if os.name == "nt" else "vp9_speed")
FF = ["ffmpeg", "-nostdin", "-v", "error", "-y"]


def run(*args, data=None):
    return subprocess.run(args, input=data, stdout=subprocess.PIPE, check=True, timeout=120).stdout


def check(stream, pix, count, source=None):
    expected = run(*FF, "-c:v", "vp9", "-i", stream, "-pix_fmt", pix, "-f", "rawvideo", "-")
    if not expected or (source is not None and source != expected):
        raise AssertionError(f"{stream.name}: reference decode differs from the generated signal")
    out = stream.with_suffix(".raw")
    run(PROGRAM, stream, out)
    actual = out.read_bytes()
    if actual != expected:
        at = next((i for i, (a, b) in enumerate(zip(actual, expected)) if a != b),
                  min(len(actual), len(expected)))
        raise AssertionError(f"{stream.name} at byte {at}, lengths {len(actual)} and {len(expected)}")
    timing = json.loads(run(PROGRAM, "--bench", stream))
    assert timing["frames"] == count and timing["elapsed_ns"] > 0
    print("ok", stream.name, count, "frames")


def signal(layout, depth, count):
    # Each plane has its own moving edges, fine texture and low bits.
    samples = array.array("B" if depth == 8 else "H")
    mask = (1 << depth) - 1
    for t in range(count):
        for p in range(3):
            w = 49 if p and layout in ("420", "422") else 97
            h = 37 if p and layout in ("420", "440") else 73
            for y in range(h):
                for x in range(w):
                    i = ((y + t) % h)*w + (x + 3*t) % w + 101*p
                    value = (i*313 + (i*i >> 2)) if x < w//2 else 17*x + 53*y - 7*t + p
                    samples.append(value & mask)
    if depth > 8 and sys.byteorder != "little":
        samples.byteswap()
    return samples.tobytes()


def odd(folder, layout, depth, lossless):
    pix = f"yuv{layout}p" + (f"{depth}le" if depth != 8 else "")
    count = 4 if lossless else 9
    src = signal(layout, depth, count)
    path = folder / (pix + ("-exact" if lossless else "-moving") + ".ivf")
    run(*FF, "-f", "rawvideo", "-video_size", "97x73", "-pixel_format", pix, "-i", "-",
        "-c:v", "libvpx-vp9", "-threads", "1", "-cpu-used", "4", "-b:v", "0",
        "-lag-in-frames", "0", "-frame-parallel", "0", "-g", "8",
        "-lossless", str(int(lossless)), "-crf", "0" if lossless else "27", path, data=src)
    check(path, pix, count, src if lossless else None)
    return path


def tiled(folder):
    for pix in ("yuv420p", "yuv420p10le"):
        path = folder / f"tiles-{pix}.ivf"
        run(*FF, "-f", "lavfi", "-i", f"testsrc2=s=1920x1080:r=12,format={pix}", "-frames:v", "4",
            "-c:v", "libvpx-vp9", "-threads", "4", "-cpu-used", "5", "-b:v", "0", "-crf", "28",
            "-tile-columns", "2", "-tile-rows", "1", "-lag-in-frames", "0", "-aq-mode", "1",
            "-frame-parallel", "0", path)
        check(path, pix, 4)


def compound(folder):
    path = folder / "altref.ivf"
    for number in ("1", "2"):
        run(*FF, "-f", "lavfi", "-i", "testsrc2=s=384x216:r=20", "-frames:v", "32",
            "-c:v", "libvpx-vp9", "-threads", "2", "-cpu-used", "3", "-b:v", "300k",
            "-lag-in-frames", "15", "-auto-alt-ref", "1", "-frame-parallel", "0",
            "-passlogfile", folder / "pass", "-pass", number, path)
    check(path, "yuv420p", 32)


def key(path):
    data = path.read_bytes()
    size, = struct.unpack_from("<I", data, 32)
    return data[44:44+size]


def ivf(header, packets):
    return header[:24] + struct.pack("<II", len(packets), 0) + b"".join(
        struct.pack("<IQ", len(packet), i) + packet for i, packet in enumerate(packets))


def transitions(folder, keys):
    # Each key replaces all eight slots. A display-only chunk reads a
    # different slot each time after switching native sample storage.
    packets = []
    expected = b""
    for i, depth in enumerate((8, 10, 12, 8)):
        packets.extend([key(keys[depth]), bytes([(0x88 if depth == 8 else 0x98) | i])])
        expected += signal("420", depth, 1)*2
    stream = folder / "switch.ivf"
    stream.write_bytes(ivf(keys[8].read_bytes(), packets))
    out = folder / "switch.raw"
    run(PROGRAM, stream, out)
    assert out.read_bytes() == expected
    assert json.loads(run(PROGRAM, "--bench", stream))["frames"] == len(packets)
    print("ok depth changes and redisplay")


def damaged(folder, keys):
    # The packet headers describe the smaller lengths accurately. Each
    # truncation leaves much less than a complete entropy-coded tile.
    # Avoid suffixes that could turn a prefix into a superframe index.
    bad = []
    for path in keys.values():
        data = key(path)
        ends = [i for i in range(1, len(data)//2) if data[i-1] >> 5 != 6]
        assert len(ends) >= 1024
        bad.extend(data[:i] for i in ends[:1024])
    bad = sorted(set(bad))
    assert len(bad) >= 2048
    original = keys[8].read_bytes()
    path = folder / "damaged.ivf"
    path.write_bytes(ivf(original, bad))
    report = json.loads(run(PROGRAM, "--check-corrupt", path))
    assert report["rejected"] == len(bad)
    print("ok rejected", len(bad), "distinct truncated VP9 chunks")

    out = folder / "kept.raw"
    out.write_bytes(b"keep")
    for broken in (original[:43], original[:-1], original + struct.pack("<IQ", 1, 9) + b"\0",
                   original[:32] + b"\xff"*4 + original[36:]):
        path.write_bytes(broken)
        result = subprocess.run([PROGRAM, path, out], capture_output=True, timeout=10)
        assert result.returncode == 1
        error = json.loads(result.stderr)["error"]
        assert error["code"] == "invalid_bitstream" and error["message"]
        assert out.read_bytes() == b"keep" and not list(folder.glob("kept.raw.*.part"))
    print("ok atomic output on failure")


def main():
    subprocess.run(["cargo", "build", "--release", "--example", "vp9_speed"], cwd=ROOT, check=True)
    print(run("ffmpeg", "-version").decode().splitlines()[0])
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        keys = {}
        for depth in (8, 10, 12):
            for layout in ("420", "422", "440", "444"):
                stream = odd(folder, layout, depth, True)
                if layout == "420":
                    keys[depth] = stream
                odd(folder, layout, depth, False)
        transitions(folder, keys)
        damaged(folder, keys)
        compound(folder)
        tiled(folder)


if __name__ == "__main__":
    main()
