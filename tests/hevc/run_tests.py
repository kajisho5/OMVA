#!/usr/bin/env python3
"""Check HEVC output bytes and hashes with streams generated in a temporary directory.

The first part is about the decoder alone. The second one is about the programs that show
or change the pictures of a movie: frame, black and convert."""
import hashlib
import json
import random
import re
import time
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
DEC = ROOT / "target/release/examples/hevc_decode"


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True, timeout=30).stdout


def compare(work, size, fmt, options, count, method, change="null"):
    src, dst = work / "input.bit", work / "decoded.yuv"
    ff = ["ffmpeg", "-v", "error", "-y"]
    pools = "2" if "wpp=1" in options else "none"
    params = f"log-level=error:pools={pools}:frame-threads=1:hash={method}:{options}"
    run(*ff, "-f", "lavfi", "-i", f"testsrc2=size={size}:rate=25,{change},format={fmt}",
        "-frames:v", str(count), "-c:v", "libx265", "-x265-params", params, "-f", "hevc", src)
    expected = run(*ff, "-f", "hevc", "-i", src, "-pix_fmt", fmt, "-f", "rawvideo", "-")
    run(DEC, src, dst)
    actual = dst.read_bytes()
    if not expected or actual != expected:
        first = next((i for i, (x, y) in enumerate(zip(actual, expected)) if x != y), min(len(actual), len(expected)))
        raise AssertionError((size, fmt, options, "first differing byte", first, len(actual), len(expected)))
    if method:
        run(DEC, "--check", src)
    print("[OK]", size, fmt, options, count, "pictures")


def crc_picture(work):
    # Multi-row x265 streams can signal the CRC of just the final
    # chroma CTU row. Compute all three CRCs independently (D-24).
    src = work / "input.bit"
    ff = ["ffmpeg", "-v", "error", "-y"]
    run(*ff, "-f", "lavfi", "-i", "testsrc2=size=146x114", "-frames:v", "1", "-c:v", "libx265",
        "-x265-params", "log-level=error:pools=none:wpp=0:no-sao=1:no-deblock=1:lossless=1:hash=2",
        "-f", "hevc", src)
    raw = run(*ff, "-apply_cropping", "0", "-i", src, "-f", "rawvideo", "-")
    n = len(raw) // 6
    payload = bytearray([132, 7, 1])
    for data in (raw[:4*n], raw[4*n:5*n], raw[5*n:]):
        crc = 65535
        for byte in data + bytes(2):
            for i in reversed(range(8)):
                bit = (byte >> i) & 1
                crc = ((crc * 2 + bit) & 65535) ^ ((crc >> 15) * 0x1021)
        payload.extend(crc.to_bytes(2, "big"))
    stream = src.read_bytes()
    start = stream.rindex(b"\x00\x00\x01\x50\x01") + 5
    if stream[start:] != payload + b"\x80":
        bad = subprocess.run([DEC, "--check", src], capture_output=True, timeout=10)
        if bad.returncode != 1 or b"picture 0, plane Cb" not in bad.stderr:
            raise AssertionError(("unexpected chroma CRC result", bad.stderr))
    src.write_bytes(stream[:start] + payload + b"\x80")
    run(DEC, "--check", src)
    payload[-1] ^= 1
    src.write_bytes(stream[:start] + payload + b"\x80")
    bad = subprocess.run([DEC, "--check", src], capture_output=True, timeout=10)
    if bad.returncode != 1 or b"picture 0, plane Cr" not in bad.stderr:
        raise AssertionError(("changed Cr CRC accepted or mislocated", bad.stderr))


def damaged(work):
    # Keep the seeds small enough to run the entire campaign with a
    # separate process and an independent timeout for each stream.
    seeds = []
    src = work / "damaged.bit"
    dst = work / "damaged.yuv"
    for fmt, opt in [("yuv420p", "bframes=0"), ("yuv420p10le", "bframes=2"),
                     ("yuv422p", "lossless=1"), ("yuv444p12le", "tskip=1")]:
        params = "log-level=error:pools=none:frame-threads=1:hash=1:wpp=0:" + opt
        run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=size=64x64,format={fmt}",
            "-frames:v", "3", "-c:v", "libx265", "-x265-params", params, "-f", "hevc", src)
        # The encoder's version message would otherwise take most of the mutations.
        nals = re.split(b"\x00\x00+\x01", src.read_bytes())[1:]
        seed = b"".join(b"\x00\x00\x01" + n for n in nals if n[0] >> 1 != 39)
        src.write_bytes(seed)
        run(DEC, "--check", src)
        seeds.append(seed)

    rng = random.Random(265)
    seen = set()
    pictures = 0
    worst = 0
    while len(seen) < 20000:
        original = rng.choice(seeds)
        i, j, k, m = sorted(rng.sample(range(len(original)+1), 4))
        mode = len(seen) % 4
        if mode == 0:
            stream = bytearray(original)
            for _ in range(rng.randrange(1, 6)):
                stream[rng.randrange(len(stream))] ^= rng.randrange(1, 256)
        elif mode == 1:
            stream = original[:i] + original[j:]
        elif mode == 2:
            stream = original[:j] + original[i:j] + original[j:]
        else:
            stream = original[:i] + original[k:m] + original[j:k] + original[i:j] + original[m:]
        key = hashlib.sha256(stream).digest()
        if key in seen or stream == original:
            continue
        seen.add(key)
        src.write_bytes(stream)
        dst.unlink(missing_ok=True)
        start = time.monotonic()
        result = subprocess.run([DEC, src, dst], capture_output=True, timeout=10)
        worst = max(worst, time.monotonic() - start)
        if result.returncode == 0 and dst.stat().st_size > 0:
            pictures += 1
        elif result.returncode == 1 and not dst.exists():
            err = json.loads(result.stderr)["error"]
            if err["category"] == "unsupported_format" or err["code"] == "invalid_bitstream":
                continue
            raise AssertionError((len(seen), err))
        else:
            raise AssertionError((len(seen), result.returncode, result.stderr[:500]))
    print("[OK]", len(seen), "damaged streams,", pictures, "with output, longest", round(worst, 3), "s")


def program(name, *args, fails=None):
    """The report of a program, or its error if it has to fail with the code `fails`."""
    r = subprocess.run([ROOT / "target/release" / name, *args], capture_output=True, text=True, timeout=60)
    if (r.returncode != 0) != (fails is not None):
        raise AssertionError((name, args, r.returncode, r.stderr[:300]))
    result = json.loads(r.stderr if fails else r.stdout)
    if fails and result["error"]["code"] != fails:
        raise AssertionError((name, args, fails, result))
    return result


SIZE = (128, 96)
RATE = 30


def decoded(path, fmt, *options):
    return run("ffmpeg", "-v", "error", "-i", path, *options, "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", fmt, "-")


def shown(picture, depth):
    """R, G and B of a 4:2:0 picture with `depth` bits, by the formulas of the
    specification of frame (§6, BT.601 with limited range)."""
    (w, h), step = SIZE, 1 if depth == 8 else 2
    values = [int.from_bytes(picture[i:i + step], "little") for i in range(0, len(picture), step)]
    if depth > 8:
        values = [min(255, (v + (1 << (depth - 9))) >> (depth - 8)) for v in values]
    cb, cr = values[w * h:w * h * 5 // 4], values[w * h * 5 // 4:]
    out = bytearray()
    for y in range(h):
        for x in range(w):
            at = y // 2 * (w // 2) + x // 2
            luma, u, v = 298 * (values[y * w + x] - 16) + 128, cb[at] - 128, cr[at] - 128
            out += bytes(min(255, max(0, c >> 8)) for c in (luma + 409 * v, luma - 100 * u - 208 * v, luma + 516 * u))
    return bytes(out)


def difference(a, b):
    """The mean square difference of the samples."""
    if len(a) != len(b) or not a:
        raise AssertionError(("lengths", len(a), len(b)))
    return sum((x - y) ** 2 for x, y in zip(a, b)) / len(a)


def programs(work):
    """frame, black and convert on movies with HEVC. What they have to return comes from
    the pictures that ffmpeg decodes, and from the times at which the source is black."""
    w, h = SIZE
    moving = f"testsrc2=size={w}x{h}:rate={RATE}:duration=2"
    def make(name, source, fmt, options, *more):
        run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", source, "-pix_fmt", fmt, "-c:v", "libx265", "-x265-params",
            f"log-level=error:pools=none:frame-threads=1:{options}", "-tag:v", "hvc1", *more, work / name)
        return work / name
    def copy(source, name, *options, **more):
        run("ffmpeg", "-v", "error", "-y", *more.get("front", []), "-i", source, "-c", "copy", *options, work / name)
        return work / name

    def without_sets(path):
        """Takes the parameter sets out of the hvcC box, so that only the samples have them."""
        data = bytearray(path.read_bytes())
        data[data.index(b"hvcC") + 4 + 22] = 0
        path.write_bytes(data)
        return path

    # Key pictures in the middle are CRA pictures here, with pictures behind them that refer
    # to what stands in front.
    plain = make("open.mp4", moving, "yuv420p", "keyint=20:min-keyint=20:bframes=4")
    movies = {
        plain: 8,
        make("closed.mp4", moving, "yuv420p", "keyint=20:open-gop=0"): 8,
        make("ten.mp4", moving, "yuv420p10le", "keyint=20:bframes=4"): 10,
        make("twelve.mov", moving, "yuv420p12le", "keyint=20"): 12,
        make("layers.mp4", moving, "yuv420p", "keyint=60:bframes=7:temporal-layers=3"): 8,
        without_sets(make("inband.mp4", moving, "yuv420p", "keyint=20:bframes=4:repeat-headers=1", "-tag:v", "hev1")): 8,
        copy(plain, "open.mkv"): 8,
        copy(plain, "open.ts"): 8,
        # An edit list hides what stands in front of 0.9 s, also pictures that cannot be decoded.
        copy(plain, "hidden.mp4", "-tag:v", "hvc1", front=["-ss", "0.9"]): 8,
    }
    png, out = work / "frame.png", work / "changed.mp4"
    for path, depth in movies.items():
        fmt = "yuv420p" if depth == 8 else f"yuv420p{depth}le"
        pictures, size = decoded(path, fmt), w * h * 3 // 2 * (1 if depth == 8 else 2)
        count = len(pictures) // size
        for number in (0, 13, 21, count - 1):
            report = program("frame", path, "--time", f"{(number + 0.5) / RATE:.6f}", "--output", png, "--overwrite")
            report = report["frame"]
            if (report["codec_name"], report["backend_id"]) != ("hevc", "omva-cpu-hevc"):
                raise AssertionError(report)
            if decoded(png, "rgb24") != shown(pictures[size * number:size * (number + 1)], depth):
                raise AssertionError((path.name, "picture", number, "differs"))
        report = program("black", path)
        if (report["summary"]["segment_count"], report["input"]["codec_name"]) != (0, "hevc"):
            raise AssertionError((path.name, report))
        program("convert", path, "--qp", "12", "--output", out, "--overwrite")
        error = difference(decoded(out, "yuv420p"), decoded(path, "yuv420p"))
        if error > 3:
            raise AssertionError((path.name, "convert", error))
        print("[OK] programs:", path.name, count, "pictures, mean square error of convert %.2f" % error)

    # An edit list can begin with a picture that is decoded behind a key picture, but refers
    # to what stands in front of it.
    data = plain.read_bytes()
    at, scale = data.index(b"elst") + 12, int.from_bytes(data[data.index(b"mdhd") + 16:][:4], "big")
    length, media = (int.from_bytes(data[at + 4 * i:][:4], "big") for i in (0, 1))
    movie_scale = int.from_bytes(data[data.index(b"mvhd") + 16:][:4], "big")
    for begin in range(14, 22):
        times = (length - begin * movie_scale // RATE, media + begin * scale // RATE)
        late = work / "late.mp4"
        late.write_bytes(data[:at] + b"".join(time.to_bytes(4, "big") for time in times) + data[at + 8:])
        program("convert", late, "--qp", "12", "--output", out, "--overwrite")
        size = w * h * 3 // 2
        error = difference(decoded(out, "yuv420p"), decoded(plain, "yuv420p")[begin * size:])
        if error > 3:
            raise AssertionError(("edit list", begin, error))
    print("[OK] programs: an edit list begins anywhere")

    # Pictures without colours get neutral ones.
    gray = make("gray.mp4", moving, "gray", "keyint=20")
    program("convert", gray, "--qp", "12", "--output", out, "--overwrite")
    data, n = decoded(out, "yuv420p"), w * h
    for at in range(0, len(data), n * 3 // 2):
        if max(abs(c - 128) for c in data[at + n:at + n * 3 // 2]) > 1:
            raise AssertionError("gray pictures got colours")
    luma = b"".join(data[at:at + n] for at in range(0, len(data), n * 3 // 2))
    if difference(luma, decoded(gray, "gray")) > 3:
        raise AssertionError("gray pictures changed")

    # One second is black, one is not, and one is almost black: in 10 bits the limit is
    # 64 + floor(0.1 * 876) = 151. With 8 bits it would be 37, which is 148.
    def dark(level):
        parts = [f"color=black:size={w}x{h}:rate={RATE}:duration=1", f"testsrc2=size={w}x{h}:rate={RATE}:duration=1",
                 f"color=black:size={w}x{h}:rate={RATE}:duration=1,format=yuv420p10le,geq=lum={level}:cb=512:cr=512"]
        graph = "".join(f"{part},format=yuv420p10le[p{i}];" for i, part in enumerate(parts)) + "[p0][p1][p2]concat=n=3"
        return program("black", make("dark.mp4", graph, "yuv420p10le", "lossless=1:keyint=30"), "--min-duration", "0.5")
    for level, expected in ((151, [(0, 1), (2, 3)]), (152, [(0, 1)])):
        report = dark(level)
        found = [(float(s["start"]), float(s["end"])) for s in report["segments"]]
        if found != expected or report["parameters"]["luma_threshold"] != 151:
            raise AssertionError((level, report))
    print("[OK] programs: black in 10 bits")

    # What cannot be shown as it is meant is refused.
    for fmt in ("yuv422p10le", "yuv444p"):
        rich = make("rich.mp4", moving, fmt, "keyint=20")
        program("frame", rich, "--output", png, "--overwrite", fails="unsupported_chroma_format")
        program("convert", rich, "--qp", "20", "--output", out, "--overwrite", fails="unsupported_chroma_format")
        program("black", rich)
    fields = make("fields.mp4", moving, "yuv420p", "interlace=tff")
    for name, *args in (("frame", "--output", png, "--overwrite"), ("convert", "--qp", "20", "--output", out, "--overwrite"), ("black",)):
        program(name, fields, *args, fails="interlaced_not_supported")

    # A stream that begins at the second key picture, whose first pictures refer to the
    # first one. Nobody can decode them, and a movie that shows them is refused.
    copy(plain, "whole.bit", "-f", "hevc", "-bsf:v", "hevc_mp4toannexb")
    stream = (work / "whole.bit").read_bytes()
    units = [at for at in range(len(stream) - 4) if stream[at:at + 3] == b"\0\0\1"]
    kind = lambda at: stream[at + 3] >> 1 & 63
    sets = b"".join(stream[a:b] for a, b in zip(units, units[1:]) if kind(a) in (32, 33, 34))
    begin = next(at for at in units if kind(at) == 21)
    if not any(kind(at) in (8, 9) for at in units):
        raise AssertionError("no picture looks back")
    (work / "rest.bit").write_bytes(sets + stream[begin:])
    run("ffmpeg", "-v", "error", "-y", "-r", str(RATE), "-i", work / "rest.bit", "-c", "copy", "-tag:v", "hvc1", work / "rest.mp4")
    program("frame", work / "rest.mp4", "--output", png, "--overwrite", fails="unsupported_format")
    program("convert", work / "rest.mp4", "--qp", "20", "--output", out, "--overwrite", fails="unsupported_format")
    program("frame", work / "rest.mp4", "--time", "1", "--output", png, "--overwrite")
    print("[OK] programs: what cannot be shown is refused")

    # The same in the middle of a movie, behind the end of a sequence: the delimiter in front
    # of the key picture becomes that end. black does not need the pictures that are lost,
    # because those around them are not black, however many threads look ahead.
    copy(plain, "two.mp4", "-tag:v", "hvc1", "-bsf:v", "hevc_metadata=aud=insert")
    data = bytearray((work / "two.mp4").read_bytes())
    unit_at = lambda at: (data[at + 4] >> 1 & 63, at + 4 + int.from_bytes(data[at:at + 4], "big"))
    ends = [at for at in range(len(data) - 8) if data[at + 4:at + 6] == b"\x46\1" and unit_at(at)[1] < len(data) - 8
            and unit_at(unit_at(at)[1])[0] == 21]
    data[ends[0] + 4] = 36 << 1
    (work / "two.mp4").write_bytes(data)
    for _ in range(10):
        if program("black", work / "two.mp4", "--min-duration", "0.5")["summary"]["segment_count"] != 0:
            raise AssertionError("black pictures that do not exist")
    program("frame", work / "two.mp4", "--time", f"{19.5 / RATE:.6f}", "--output", png, "--overwrite", fails="unsupported_format")
    program("frame", work / "two.mp4", "--time", f"{20.5 / RATE:.6f}", "--output", png, "--overwrite")
    print("[OK] programs: pictures that nobody needs are no error")


def main():
    subprocess.run(["cargo", "build", "--release", "--bins", "--example", "hevc_decode"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        damaged(Path(tmp))
        crc_picture(Path(tmp))
        for fmt in ("gray12le", "yuv422p12le", "yuv444p12le"):
            compare(Path(tmp), "146x114", fmt, "wpp=0:bframes=3:tskip=1", 8, 1)
        for fmt, opt in [
            ("yuv420p", "slices=1"),
            ("yuv420p10le", "slices=2"),
            ("yuv444p", "slices=3:lossless=1"),
            ("yuv420p", "slices=4:bframes=0"),
        ]:
            compare(Path(tmp), "386x258", fmt, "wpp=1:" + opt, 6, 1)
        for fmt, opt in [
            ("yuv420p", "no-sao=1"),
            ("yuv420p", "no-deblock=1"),
            ("yuv420p10le", "bframes=0:deblock=-2,3"),
            ("yuv422p", "bframes=3"),
            ("yuv444p", "bframes=3"),
        ]:
            compare(Path(tmp), "246x186", fmt, "wpp=0:" + opt, 8, 1)
        for fmt, size, opt in [
            ("yuv420p", "128x96", "bframes=0"),
            ("yuv420p", "128x96", "bframes=4"),
            ("yuv420p", "246x186", "bframes=4:amp=1:rect=1"),
            ("yuv420p10le", "144x128", "bframes=4:weightb=1:weightp=1:ref=6"),
            ("yuv422p10le", "146x114", "bframes=3:amp=1:rect=1"),
            ("yuv444p", "128x96", "bframes=2:lossless=1"),
        ]:
            compare(Path(tmp), size, fmt, "no-sao=1:no-deblock=1:wpp=0:" + opt, 12, 1)
        # Offsets in units of 8-bit samples, and intra blocks beside inter ones that
        # they must not use.
        compare(Path(tmp), "144x128", "yuv420p10le", "bframes=0:weightp=1:wpp=0", 12, 1, "fade=out:0:12")
        compare(Path(tmp), "144x128", "yuv420p", "bframes=2:constrained-intra=1:crf=34:wpp=0", 12, 1, "noise=alls=40:allf=t")
        programs(Path(tmp))
        for fmt in ("yuv420p", "yuv422p", "yuv444p", "yuv420p10le", "yuv422p10le", "yuv444p10le", "gray"):
            # Multiple CTU rows exercise unavailable bottom-left reference samples.
            for i, opt in enumerate(("crf=18:tskip=1", "lossless=1", "qp=27:scaling-list=default")):
                params = "no-sao=1:no-deblock=1:wpp=0:keyint=1:" + opt
                compare(Path(tmp), "146x114", fmt, params, 2, [1, 1, 3][i])


if __name__ == "__main__":
    main()
