"""Check MPEG-2 display order and sample errors on generated elementary streams."""
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
PROGRAM = TARGET / "release/examples" / ("mpeg2_speed.exe" if os.name == "nt" else "mpeg2_speed")
FF = ["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-y"]


def run(*args, data=None):
    return subprocess.run(args, input=data, stdout=subprocess.PIPE, check=True, timeout=120).stdout


def compare(path, pix, width, height, count, known=None):
    expected = run(*FF, "-c:v", "mpeg2video", "-f", "mpegvideo", "-i", path,
                   "-fps_mode", "passthrough", "-pix_fmt", pix, "-f", "rawvideo", "-")
    out = path.with_suffix(".yuv")
    run(PROGRAM, path, out)
    actual = out.read_bytes()
    total = count * width * height * (3 if pix == "yuv420p" else 4) // 2
    assert len(expected) == len(actual) == total, (path.name, len(expected), len(actual), total)
    if known is not None:
        assert actual == known, f"{path.name}: changed a constant block"
    changed = peak = absolute = squared = 0
    if actual != expected:
        for a, b in zip(actual, expected):
            delta = abs(a - b)
            changed += delta != 0
            peak = max(peak, delta)
            absolute += delta
            squared += delta * delta
    print(f"{path.name} {count} frames, {changed}/{total} differ, peak {peak}, "
          f"MAE {absolute/total:.9g}, MSE {squared/total:.9g}")
    assert peak == 0, f"{path.name}: first difference at byte " + str(
        next(i for i, (a, b) in enumerate(zip(actual, expected)) if a != b))
    report = json.loads(run(PROGRAM, "--bench", path))
    assert report["frames"] == count and report["elapsed_ns"] > 0
    return total


def blocks(folder, pix):
    # A constant 8x8 block has only a DC value. Vary the block levels
    # across both axes and between pictures, including both chroma planes.
    path = folder / f"dc-{pix}.m2v"
    w, h, n = 64, 48, 6
    source = bytearray()
    for t in range(n):
        for p in range(3):
            cols = w // 2 if p else w
            rows = h // 2 if p and pix == "yuv420p" else h
            for y in range(rows):
                for x in range(cols):
                    source.append(16 + 12*((x//8 + 3*(y//8) + 5*t + 7*p) % 18))
    run(*FF, "-f", "rawvideo", "-pixel_format", pix, "-video_size", f"{w}x{h}",
        "-framerate", "25", "-i", "-", "-c:v", "mpeg2video", "-g", "1", "-q:v", "2",
        "-f", "mpeg2video", path, data=source)
    return compare(path, pix, w, h, n, source)


def moving(folder, pix, size, count, bframes, interlaced):
    w, h = size
    path = folder / f"moving-{pix}-{w}x{h}-b{bframes}-i{int(interlaced)}.m2v"
    extra = []
    if interlaced:
        extra = ["-flags", "+ildct+ilme", "-alternate_scan", "1", "-intra_vlc", "1",
                 "-non_linear_quant", "1", "-qmax", "28"]
    run(*FF, "-f", "lavfi", "-i", f"testsrc2=size={w}x{h}:rate=25", "-frames:v", str(count),
        "-c:v", "mpeg2video", "-pix_fmt", pix, "-threads", "2", "-g", "7", "-bf", str(bframes),
        "-q:v", "4", *extra, "-f", "mpeg2video", path)
    if bframes:
        pictures = [part[2] >> 3 & 7 for part in path.read_bytes().split(b"\0\0\1") if part[:1] == b"\0"]
        assert set(pictures) == {1, 2, 3}, (path.name, pictures)
    return compare(path, pix, w, h, count)


def damaged(folder):
    # Keep the sequence, picture extension and at least part of the first
    # slice. End at distinct byte positions before the last row of the
    # first picture. Even a slice ending on a byte boundary then lacks MBs.
    path = folder / "texture.m2v"
    w, h = 128, 80
    texture = bytes((i*313 + (i*i >> 2)) & 255 for i in range(w*h*3//2))
    run(*FF, "-f", "rawvideo", "-pixel_format", "yuv420p", "-video_size", f"{w}x{h}",
        "-framerate", "25", "-i", "-", "-c:v", "mpeg2video", "-threads", "1",
        "-q:v", "2", "-f", "mpeg2video", path, data=texture)
    data = path.read_bytes()
    first = data.index(b"\0\0\1\x01") + 5
    last = data.index(b"\0\0\1\x05", first)
    count = 2048
    assert last - first >= count
    batch = folder / "prefixes.bin"
    with batch.open("wb") as f:
        for i in range(count):
            end = first + i*(last - first)//count
            f.write(struct.pack("<I", end))
            f.write(data[:end])
    assert json.loads(run(PROGRAM, "--check-corrupt", batch)) == {"rejected": count}
    print("ok rejected", count, "distinct truncated MPEG-2 streams")

    # A late failure after complete pictures must leave no partial output.
    out = folder / "kept.yuv"
    out.write_bytes(b"keep")
    complete = (folder / "dc-yuv420p.m2v").read_bytes()
    for bad in (data[:first], data[:last], complete + b"\0\0\1\xb5"):
        path.write_bytes(bad)
        result = subprocess.run([PROGRAM, path, out], capture_output=True, timeout=10)
        assert result.returncode == 1
        error = json.loads(result.stderr)["error"]
        assert error["code"] == "invalid_bitstream" and error["message"]
        assert out.read_bytes() == b"keep" and not list(folder.glob("kept.yuv.*.part"))
    print("ok existing output preserved")


def main():
    subprocess.run(["cargo", "build", "--release", "--example", "mpeg2_speed"], cwd=ROOT, check=True)
    print(run("ffmpeg", "-version").decode().splitlines()[0])
    total = 0
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        for pix in ("yuv420p", "yuv422p"):
            total += blocks(folder, pix)
            for bframes in (0, 2):
                for interlaced in (False, True):
                    total += moving(folder, pix, (174, 98), 12, bframes, interlaced)
            total += moving(folder, pix, (1920, 1080), 6, 2, False)
        damaged(folder)
    print("ok", total, "samples")


if __name__ == "__main__":
    main()
