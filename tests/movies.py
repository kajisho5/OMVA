"""What the suites of the video codecs have in common: they run the programs that show or
change the pictures of a movie (frame, black and convert), and compare with what ffmpeg
decodes."""
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def run(*args):
    return subprocess.run(args, stdout=subprocess.PIPE, check=True, timeout=60).stdout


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


BT601, BT709 = (409, 100, 208, 516), (459, 55, 136, 541)


def shown(picture, depth, matrix=BT601, has_fields=False):
    """R, G and B of a 4:2:0 picture with `depth` bits, by the formulas of the
    specification of frame (§6, limited range)."""
    a, b, c, d = matrix
    (w, h), step = SIZE, 1 if depth == 8 else 2
    values = [int.from_bytes(picture[i:i + step], "little") for i in range(0, len(picture), step)]
    if depth > 8:
        values = [min(255, (v + (1 << (depth - 9))) >> (depth - 8)) for v in values]
    cb, cr = values[w * h:w * h * 5 // 4], values[w * h * 5 // 4:]
    out = bytearray()
    for y in range(h):
        for x in range(w):
            # The rows of colour belong to the two fields in turn.
            at = (2 * (y // 4) + y % 2 if has_fields else y // 2) * (w // 2) + x // 2
            luma, u, v = 298 * (values[y * w + x] - 16) + 128, cb[at] - 128, cr[at] - 128
            out += bytes(min(255, max(0, s >> 8)) for s in (luma + a * v, luma - b * u - c * v, luma + d * u))
    return bytes(out)


def difference(a, b):
    """The mean square difference of the samples."""
    if len(a) != len(b) or not a:
        raise AssertionError(("lengths", len(a), len(b)))
    return sum((x - y) ** 2 for x, y in zip(a, b)) / len(a)


def check(movies, codec, folder, matrix=BT601):
    """Every one of `movies`, which maps a path to its bits per sample: some pictures of
    frame, that black finds nothing, and all pictures of convert."""
    (w, h), png, out = SIZE, folder / "frame.png", folder / "changed.mp4"
    for path, depth in movies.items():
        fmt = "yuv420p" if depth == 8 else f"yuv420p{depth}le"
        pictures, size = decoded(path, fmt), w * h * 3 // 2 * (1 if depth == 8 else 2)
        count = len(pictures) // size
        for number in (0, 13, 21, count - 1):
            report = program("frame", path, "--time", f"{(number + 0.5) / RATE:.6f}", "--output", png, "--overwrite")
            report = report["frame"]
            if (report["codec_name"], report["backend_id"]) != (codec, f"omva-cpu-{codec.removesuffix('video')}"):
                raise AssertionError(report)
            if decoded(png, "rgb24") != shown(pictures[size * number:size * (number + 1)], depth, matrix):
                raise AssertionError((path.name, "picture", number, "differs"))
        report = program("black", path)
        if (report["summary"]["segment_count"], report["input"]["codec_name"]) != (0, codec):
            raise AssertionError((path.name, report))
        report = program("convert", path, "--qp", "12", "--output", out, "--overwrite")
        # The configuration of the old decoder is not something that got lost.
        if any(name.endswith(("C", "esds")) for name in report["not_carried_over"]):
            raise AssertionError((path.name, report["not_carried_over"]))
        error = difference(decoded(out, "yuv420p"), decoded(path, "yuv420p"))
        if error > 3:
            raise AssertionError((path.name, "convert", error))
        print("[OK] programs:", path.name, count, "pictures, mean square error of convert %.2f" % error)


def check_gray(path, folder):
    """Pictures without colours get neutral ones."""
    out, n = folder / "changed.mp4", SIZE[0] * SIZE[1]
    program("convert", path, "--qp", "12", "--output", out, "--overwrite")
    # The planes as they are: ffmpeg takes gray pictures for those with the full range.
    data = decoded(out, decoded_format(out))
    for at in range(0, len(data), n * 3 // 2):
        if max(abs(c - 128) for c in data[at + n:at + n * 3 // 2]) > 1:
            raise AssertionError("gray pictures got colours")
    luma = b"".join(data[at:at + n] for at in range(0, len(data), n * 3 // 2))
    if difference(luma, decoded(path, "gray")) > 3:
        raise AssertionError("gray pictures changed")


def bt709(pixels):
    """The planes Y, Cb and Cr by the definition of BT.709 in real numbers, from pixels R, G
    and B with the range of computers."""
    pixels = list(pixels)
    luma = [0.2126 * r + 0.7152 * g + 0.0722 * b for r, g, b in pixels]
    return ([16 + 219 / 255 * y for y in luma], [128 + 224 / 255 * (p[2] - y) / 1.8556 for p, y in zip(pixels, luma)],
            [128 + 224 / 255 * (p[0] - y) / 1.5748 for p, y in zip(pixels, luma)])


def coarse(plane, w, h, across, down):
    """A plane of colour as 4:2:0 has it. Its samples lie in the middle of two lines, and at
    the first of two columns."""
    weights = ((-1, 1), (0, 2), (1, 1)) if across == 1 else ((0, 1),)
    rows = (0, 1) if down == 1 else (0,)
    value = lambda x, y: sum(k * plane[(y + j) // down * (w // across) + min(w - 1, max(0, x + i)) // across] for i, k in weights for j in rows)
    whole = sum(k for _, k in weights) * len(rows)
    return [value(x, y) / whole for y in range(0, h, 2) for x in range(0, w, 2)]


def check_colors(path, folder, matrix=BT601):
    """More samples of colour than 4:2:0 has, or R, G and B: frame uses each of them, black
    does not take one of them for luma, and convert gives those of 4:2:0."""
    (w, h), fmt = SIZE, decoded_format(path)
    is_rgb = fmt.startswith("gbrp")
    across, down = (1, 1) if is_rgb else {"420": (2, 2), "422": (2, 1), "444": (1, 1), "440": (1, 2)}[fmt[3:6]]
    depth = next((d for d in (10, 12) if fmt.endswith(f"{d}le")), 8)
    size, wide = w * h + 2 * (w // across) * (h // down), 1 if depth == 8 else 2
    data, png, out = decoded(path, fmt)[13 * size * wide:14 * size * wide], folder / "frame.png", folder / "changed.mp4"
    values = [int.from_bytes(data[i:i + wide], "little") for i in range(0, len(data), wide)]
    is_full = is_rgb and run("ffprobe", "-v", "error", "-show_entries", "stream=color_range", "-of", "csv=p=0", path).decode().strip() == "pc"
    most = (1 << depth) - 1
    if is_full:
        values = [(2 * 255 * v + most) // (2 * most) for v in values]
    elif depth > 8:
        values = [min(255, (v + (1 << (depth - 9))) >> (depth - 8)) for v in values]
    first, second, third = values[:w * h], values[w * h:(w * h + size) // 2], values[(w * h + size) // 2:]
    at = lambda plane, x, y: plane[y // down * (w // across) + x // across]
    a, b, c, d = matrix
    expected = bytearray()
    for y in range(h):
        for x in range(w):
            one, two, three = first[y * w + x], at(second, x, y), at(third, x, y)
            if is_full:
                expected += bytes((three, one, two))
                continue
            luma, u, v = 298 * (one - 16) + 128, two - 128, three - 128
            sums = (luma + a * v, luma - b * u - c * v, luma + d * u)
            if is_rgb:
                sums = [298 * (value - 16) + 128 for value in (three, one, two)]
            expected += bytes(min(255, max(0, s >> 8)) for s in sums)
    program("frame", path, "--time", f"{13.5 / RATE:.6f}", "--output", png, "--overwrite")
    if decoded(png, "rgb24") != expected:
        raise AssertionError((path, fmt, "the picture of frame"))

    if is_rgb:
        if not is_full:
            raise AssertionError("R, G and B with the range of television are not expected here")
        first, second, third = bt709(zip(third, first, second))
    second, third = (coarse(plane, w, h, across, down) for plane in (second, third))
    program("convert", path, "--qp", "6", "--output", out, "--overwrite")
    picture = decoded(out, "yuv420p")[13 * (w * h * 3 // 2):][:w * h * 3 // 2]
    found = picture[:w * h], picture[w * h:w * h * 5 // 4], picture[w * h * 5 // 4:]
    errors = [difference(a, b) for a, b in zip(found, (first, second, third))]
    if errors[0] > 1.5 or max(errors) > 12:
        raise AssertionError((path, fmt, "the picture of convert", errors))
    if program("black", path, "--min-duration", "0")["segments"]:
        raise AssertionError((path, fmt, "is not black"))


def decoded_format(path):
    return run("ffprobe", "-v", "error", "-show_entries", "stream=pix_fmt", "-of", "csv=p=0", path).decode().strip()


def check_black(make):
    """One second is black, one is not, and one is almost black: in 10 bits the limit is
    64 + floor(0.1 * 876) = 151. With 8 bits it would be 37, which is 148. `make` writes a
    movie without loss from a source with 10 bits."""
    (w, h), size = SIZE, "size=%dx%d" % SIZE
    for level, expected in ((151, [(0, 1), (2, 3)]), (152, [(0, 1)])):
        parts = [f"color=black:{size}:rate={RATE}:duration=1", f"testsrc2={size}:rate={RATE}:duration=1",
                 f"color=black:{size}:rate={RATE}:duration=1,format=yuv420p10le,geq=lum={level}:cb=512:cr=512"]
        graph = "".join(f"{part},format=yuv420p10le[p{i}];" for i, part in enumerate(parts)) + "[p0][p1][p2]concat=n=3"
        report = program("black", make(graph), "--min-duration", "0.5")
        found = [(float(s["start"]), float(s["end"])) for s in report["segments"]]
        if found != expected or report["parameters"]["luma_threshold"] != 151:
            raise AssertionError((level, report))
    print("[OK] programs: black in 10 bits")


def check_refused(path, code, folder, *names):
    """Programs that have to refuse the movie with this code."""
    for name in names:
        args = {"frame": ["--output", folder / "frame.png", "--overwrite"], "black": [],
                "convert": ["--qp", "20", "--output", folder / "changed.mp4", "--overwrite"]}[name]
        program(name, path, *args, fails=code)


def check_sizes(first, second, folder):
    """Two movies with pictures of different sizes, one behind the other in one track. Each
    picture can be taken out, but there is no movie with both."""
    parts, both = folder / "parts.txt", folder / "both.mkv"
    parts.write_text("".join(f"file '{path.as_posix()}'\n" for path in (first, second)))
    run("ffmpeg", "-v", "error", "-y", "-f", "concat", "-safe", "0", "-i", parts, "-c", "copy", both)
    for time, size in (("0.5", SIZE), ("2.5", (192, 112))):
        report = program("frame", both, "--time", time, "--output", folder / "frame.png", "--overwrite")["frame"]
        if (report["width"], report["height"]) != size:
            raise AssertionError((time, size, report))
    check_refused(both, "unsupported_format", folder, "black", "convert")
    print("[OK] programs: the size changes within the track")


def same_pixels(a, b):
    """Whether two pictures in RGBA look the same: what cannot be seen has no colour."""
    clear = lambda data: [data[i:i + 4] if data[i + 3] else bytes(4) for i in range(0, len(data), 4)]
    return len(a) == len(b) and clear(a) == clear(b)


def check_pixels(path, codec, folder, size, times, pictures=None):
    """Each picture of a movie whose pixels are kept without loss. `times` has the moment at
    which each picture begins and the end of the last one, or is None for a single picture."""
    png, n = folder / "frame.png", 4 * size[0] * size[1]
    pictures = pictures or decoded(path, "rgba")
    report = program("probe", path)
    stream = report["streams"][0]
    found = stream["codec_name"], stream["width"], stream["height"], stream.get("duration")
    if found != (codec, *size, times and times[-1]) or len(pictures) != n * (len(times) - 1 if times else 1):
        raise AssertionError((path, found, times, len(pictures) / n))
    for number in range(len(pictures) // n):
        middle = [] if times is None else ["--time", f"{(times[number] + times[number + 1]) / 2:.6f}"]
        shown = program("frame", path, *middle, "--output", png, "--overwrite")["frame"]
        if (shown["codec_name"], shown["backend_id"]) != (codec, f"omva-cpu-{codec}"):
            raise AssertionError((path, shown))
        if not same_pixels(decoded(png, "rgba"), pictures[n * number:n * (number + 1)]):
            raise AssertionError((path, "picture", number, "differs"))
    return report


def check_converted(path, folder, size, most=12):
    """The first picture of convert, from pixels without loss."""
    (w, h), out = size, folder / "changed.mp4"
    report = program("convert", path, "--qp", "6", "--output", out, "--overwrite")
    data, pixels = decoded(out, "yuv420p"), decoded(path, "rgba")[:4 * w * h]
    found = data[:w * h], data[w * h:w * h * 5 // 4], data[w * h * 5 // 4:w * h * 3 // 2]
    first, *colors = bt709(pixels[i:i + 3] for i in range(0, len(pixels), 4))
    errors = [difference(a, b) for a, b in zip(found, (first, *(coarse(plane, w, h, 1, 1) for plane in colors)))]
    if errors[0] > 1.5 or max(errors) > most:
        raise AssertionError((path, "the picture of convert", errors))
    return report


def check_transparent(path, folder, is_large=True):
    """A movie that is transparent in parts has no brightness of its own."""
    program("black", path, fails="unsupported_format")
    (skipped,) = program("faults", path)["not_examined"]
    assert (skipped["kind"], skipped["reason"].split(":")[0]) == ("still_picture", "unsupported_format"), skipped
    if is_large:
        program("convert", "--qp", "30", path, "--output", folder / "clear.mp4", fails="unsupported_format")


def check_no_copy(path, folder):
    """An animation is no track of a movie, but convert makes one of it."""
    for name in ("copy.mp4", "copy.mkv"):
        program("remux", path, "--output", folder / name, fails="unsupported_codec")
        if (folder / name).exists():
            raise AssertionError((path, "left an output"))
