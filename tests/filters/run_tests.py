"""The filters of convert for pictures and for sound. What they give is compared with values that
follow from the definition of the filter, and with the filters of ffmpeg that do the same."""
import json
import math
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
from movies import program, run  # noqa: E402

FF = ("ffmpeg", "-v", "error", "-y", "-bitexact")
X264 = ("-c:v", "libx264", "-pix_fmt", "yuv420p", "-qp", "4", "-g", "25")
WIDTH, HEIGHT, RATE = 160, 96, 25
# The share of R and of B in Y, and the name that x264 has for the matrix.
MATRICES = {"bt709": (0.2126, 0.0722), "smpte170m": (0.299, 0.114), "bt2020nc": (0.2627, 0.0593)}


def convert(source, output, *filters, sound=(), options=("--qp", "4")):
    """The report of convert with these filters for the pictures and for the sound."""
    named = [word for text in filters for word in ("--filter", text)] + [word for text in sound for word in ("--sound-filter", text)]
    rate = ("--sound-bit-rate", "256000") if sound else ()
    return program("convert", source, "--output", output, "--overwrite", *(options if filters else ()), *rate, *named)


def refused(source, output, *filters, sound=(), code="invalid_filter", options=()):
    named = [word for text in filters for word in ("--filter", text)] + [word for text in sound for word in ("--sound-filter", text)]
    output.unlink(missing_ok=True)
    done = subprocess.run([ROOT / "target/release/convert", source, "--output", output, *options, *named], capture_output=True)
    found = json.loads(done.stderr)["error"] if done.stderr else None
    if done.returncode != 1 or found["code"] != code or output.exists():
        raise AssertionError((filters, sound, code, done.returncode, found))
    return found["message"]


def planes(path, *options):
    """Y, Cb and Cr of each picture, in the order in which they are shown."""
    data = run("ffmpeg", "-v", "error", "-noautorotate", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", *options, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-")
    size = WIDTH * HEIGHT
    if not data or len(data) % (size * 3 // 2):
        raise AssertionError((path, len(data)))
    return [(data[at:at + size], data[at + size:at + size * 5 // 4], data[at + size * 5 // 4:at + size * 3 // 2]) for at in range(0, len(data), size * 3 // 2)]


def near(a, b, limit, what):
    worst = max(abs(x - y) for x, y in zip(a, b, strict=True))
    if worst > limit:
        raise AssertionError((what, "differs by", worst, list(a)[:6], list(b)[:6]))


def code_of(rgb, matrix="bt709", is_full=False):
    """Y, Cb and Cr of a colour (Rec. ITU-R BT.709, §3)."""
    kr, kb = MATRICES[matrix]
    r, g, b = (min(max(value, 0), 1) for value in rgb)
    y = kr * r + (1 - kr - kb) * g + kb * b
    black, white, span = (0, 255, 255) if is_full else (16, 219, 224)
    return (black + white * y, 128 + span * (b - y) / (2 - 2 * kb), 128 + span * (r - y) / (2 - 2 * kr))


def rgb_of(code, matrix="bt709", is_full=False):
    kr, kb = MATRICES[matrix]
    black, white, span = (0, 255, 255) if is_full else (16, 219, 224)
    y, b, r = (code[0] - black) / white, (code[1] - 128) / span * (2 - 2 * kb), (code[2] - 128) / span * (2 - 2 * kr)
    return [min(max(value, 0), 1) for value in (y + r, y - (kr * r + kb * b) / (1 - kr - kb), y + b)]


def flat(path, rgb, matrix="bt709", is_full=False, seconds=1):
    """A movie of one colour, and the codes that it really has."""
    code = bytes(round(value) for value in code_of(rgb, matrix, is_full))
    picture = code[:1] * (WIDTH * HEIGHT) + code[1:2] * (WIDTH * HEIGHT // 4) + code[2:] * (WIDTH * HEIGHT // 4)
    subprocess.run([*FF, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", f"{WIDTH}x{HEIGHT}", "-r", str(RATE), "-i", "-",
                    *X264, "-vf", f"setparams=colorspace={matrix}:range={'full' if is_full else 'limited'}", path], input=picture * (RATE * seconds), check=True, timeout=60)
    return code


def luma(rgb):
    return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]


def check_colors(folder):
    """Filters for colours, on flat pictures, for each matrix and range."""
    def faded(amount):
        return lambda rgb: [value * (1 - amount) for value in rgb]

    definitions = [
        ("brightness offset=0.1", lambda rgb: [value + 0.1 for value in rgb]),
        ("brightness offset=-1", lambda rgb: [0, 0, 0]),
        ("contrast factor=1.5", lambda rgb: [(value - 0.5) * 1.5 + 0.5 for value in rgb]),
        ("gamma gamma=2", lambda rgb: [value ** 0.5 for value in rgb]),
        ("levels black=0.1 white=0.9", lambda rgb: [(value - 0.1) / 0.8 for value in rgb]),
        ("mixer m00=0 m01=1 m11=0 m12=1 m22=0 m20=1", lambda rgb: [rgb[1], rgb[2], rgb[0]]),
        ("fade amount=0.25", faded(0.25)),
        ("fade amount=1 red=1", lambda rgb: [1, 0, 0]),
    ]
    colors = [(0.2, 0.5, 0.8), (0, 0, 0), (1, 1, 1), (0.9, 0.3, 0.1)]
    for number, (matrix, is_full, rgb) in enumerate([("bt709", False, color) for color in colors] + [("bt709", True, colors[0]), ("bt709", True, colors[1]), ("smpte170m", False, colors[0]), ("bt2020nc", False, colors[3])]):
        source = folder / "flat.mp4"
        code = flat(source, rgb, matrix, is_full)
        for text, change in definitions:
            report = convert(source, folder / "o.mp4", text)
            if report["pictures"]["filters"] != text.split()[0]:
                raise AssertionError(report["pictures"])
            expected = code_of(change(rgb_of(code, matrix, is_full)), matrix, is_full)
            for picture in planes(folder / "o.mp4")[::12]:
                found = [plane[len(plane) // 2] for plane in picture]
                near(found, expected, 1.2, (matrix, is_full, rgb, text))
        # Saturation keeps the luma, which each matrix forms in its own way.
        convert(source, folder / "o.mp4", "saturation factor=0.5")
        found = [plane[len(plane) // 2] for plane in planes(folder / "o.mp4")[3]]
        near(found, (code[0], 64 + code[1] / 2, 64 + code[2] / 2), 1.2, (matrix, is_full, rgb, "saturation"))
        # None of the colours is green, and gray has the same luma.
        convert(source, folder / "o.mp4", "keep_hsv hue=120 radius=10")
        found = [plane[len(plane) // 2] for plane in planes(folder / "o.mp4")[3]]
        near(found, (code[0], 128, 128), 1.2, (matrix, is_full, rgb, "keep_hsv"))
    # What only the file states counts, and not what a picture of this size usually has.
    code = flat(source, colors[0], "bt709")
    strip = "h264_metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=2"
    run(*FF, "-i", source, "-c", "copy", "-bsf:v", strip, folder / "box.mp4")
    convert(folder / "box.mp4", folder / "o.mp4", "saturation factor=0.5")
    near([plane[0] for plane in planes(folder / "o.mp4")[3]], (code[0], 64 + code[1] / 2, 64 + code[2] / 2), 1.2, "the colours of the file")
    run(*FF, "-i", source, *X264, "-vf", "setparams=color_trc=smpte2084:color_primaries=bt2020:colorspace=bt2020nc", folder / "pq.mp4")
    run(*FF, "-i", folder / "pq.mp4", "-c", "copy", "-bsf:v", strip, folder / "box.mp4")
    refused(folder / "box.mp4", folder / "o.mp4", "gamma", code="unsupported_format")
    # Gray has the luma of the picture, and hue turns the colours without changing black and white.
    code = flat(folder / "flat.mp4", colors[0])
    convert(folder / "flat.mp4", folder / "o.mp4", "saturation factor=0")
    near([plane[0] for plane in planes(folder / "o.mp4")[3]], (code[0], 128, 128), 1, "saturation 0")
    for gray in (0, 0.5, 1):
        code = flat(folder / "flat.mp4", (gray,) * 3)
        convert(folder / "flat.mp4", folder / "o.mp4", "hue angle=70", "saturation factor=3", "vibrance amount=1")
        near([plane[0] for plane in planes(folder / "o.mp4")[3]], code, 1, ("gray", gray))


def sample(path, seconds=3, *options):
    run(*FF, "-f", "lavfi", "-i", f"testsrc2=size={WIDTH}x{HEIGHT}:rate={RATE}:duration={seconds}", *options, *X264, "-vf", "setparams=colorspace=bt709:range=limited", path)
    return planes(path)


def check_times(folder):
    """When filters work: at which pictures they begin and end, and how a fade goes."""
    source, output = folder / "a.mp4", folder / "o.mp4"
    was = sample(source)
    convert(source, output, "brightness offset=-1 from=0.5 to=1.24")
    for number, (before, after) in enumerate(zip(was, planes(output), strict=True)):
        # Picture 13 is the first one that is shown from 0.5 s on, and 30 the last one before 1.24 s.
        if 13 <= number <= 30:
            near(after[0][::97], [16] * len(after[0][::97]), 1, ("black", number))
        else:
            near(after[0], before[0], 6, ("as before", number))
    convert(source, output, "fade_in length=1", "fade_out length=0.8 to=2.8")
    run(*FF, "-i", source, "-vf", "fade=in:st=0:d=1,fade=out:st=2:d=0.8", *X264, folder / "ff.mp4")
    white = flat(folder / "white.mp4", (1, 1, 1), seconds=3)
    for number, (ours, theirs) in enumerate(zip(planes(output), planes(folder / "ff.mp4"), strict=True)):
        near([sum(plane) / len(plane) for plane in ours], [sum(plane) / len(plane) for plane in theirs], 1, ("fade", number))
    convert(folder / "white.mp4", output, "fade_in length=1 from=0.4", "fade_out length=1 blue=1")
    for text in ("fade_in length=3.1", "fade_in length=2 from=1.5", f"brightness offset=0.1 from={12.1 / RATE} to={12.9 / RATE}"):
        refused(source, output, text)
    # A picture that is shown again at another rate is filtered for each of its times.
    run(*FF, "-i", folder / "white.mp4", "-vf", "fps=1", *X264, folder / "slides.mp4")
    convert(folder / "slides.mp4", output, "fade_in length=2", "noise amplitude=3", options=("--rate", str(RATE), "--qp", "4"))
    slides = planes(output)
    near([sum(picture[0]) / len(picture[0]) for picture in slides], [16 + 219 * min(number / RATE / 2, 1) for number in range(len(slides))], 2, "slides")
    if len(slides) != 3 * RATE or slides[1][0] == slides[2][0]:
        raise AssertionError(len(slides))
    convert(folder / "white.mp4", output, "fade_in length=1 from=0.4", "fade_out length=1 blue=1")
    blue = code_of((0, 0, 1))
    for number, picture in enumerate(planes(output)):
        time = number / RATE
        light = min(max((time - 0.4) / 1, 0), 1)
        gone = min(max((time - 2) / 1, 0), 1)
        near([picture[0][0]], [16 + 219 * light * (1 - gone) + (blue[0] - 16) * gone], 1.2, ("fade of white", number))
    assert white[0] == 235


def check_overlay(folder):
    """A picture with transparency, its place, the other modes, and a movie that is turned."""
    source, output, logo = folder / "a.mp4", folder / "o.mp4", folder / "a b logo.png"
    was = sample(source, 1)
    run(*FF, "-f", "lavfi", "-i", "color=red:size=40x30", "-f", "lavfi", "-i", "color=white:size=40x30", "-filter_complex",
        "[0]format=rgba,geq=r='X*6':g=200:b='Y*8':a='if(lt(X,20),255,Y*8)'", "-frames:v", "1", logo)
    for x, y in ((0, 0), (30, 20), (-10, -6), (140, 80)):
        convert(source, output, f'overlay input="{logo}" x={x} y={y}')
        run(*FF, "-i", source, "-i", logo, "-filter_complex", f"[0]scale=out_color_matrix=bt709:sws_dither=none,format=gbrp[a];[a][1]overlay=x={x}:y={y}:format=gbrp,scale=out_color_matrix=bt709:out_range=limited:sws_dither=none,format=yuv420p", *X264, folder / "ff.mp4")
        covered = [v * WIDTH + u for v in range(max(y, 0), min(y + 30, HEIGHT)) for u in range(max(x, 0), min(x + 40, WIDTH))]
        others = sorted(set(range(WIDTH * HEIGHT)) - set(covered))
        for ours, theirs, before in zip(planes(output), planes(folder / "ff.mp4"), was, strict=True):
            # Beside the picture nothing changes. Within it, ffmpeg interpolates the samples of colour.
            near([ours[0][at] for at in others], [before[0][at] for at in others], 7, ("beside the overlay", x, y))
            distances = [abs(ours[0][at] - theirs[0][at]) for at in covered]
            near([sum(distances) / len(distances)], [0], 2, ("overlay", x, y))
    # Half of the picture at half of the light.
    black, white = folder / "black.mp4", folder / "white.png"
    flat(black, (0, 0, 0))
    run(*FF, "-f", "lavfi", "-i", f"color=white:size={WIDTH // 2}x{HEIGHT}", "-frames:v", "1", white)
    convert(black, output, f"overlay input={white} x=80 opacity=0.5 from=0.4")
    for number, picture in enumerate(planes(output)):
        near([picture[0][79], picture[0][80]], [16, 125.5 if number >= 10 else 16], 1, ("half", number))
    # The filter sees the movie as it is shown. The upper left corner is the lower left one of the samples.
    turned = folder / "turned.mp4"
    run(*FF, "-display_rotation", "-90", "-i", black, "-c", "copy", turned)
    run(*FF, "-f", "lavfi", "-i", "color=white:size=16x16", "-frames:v", "1", white)
    report = convert(turned, output, f"overlay input={white}")
    data = run("ffmpeg", "-v", "error", "-i", output, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-")
    if report["pictures"]["size"] != f"{HEIGHT}x{WIDTH}" or len(data) != WIDTH * HEIGHT or data[4 * HEIGHT + 4] < 230 or data[4 * HEIGHT + 30] > 20 or data[30 * HEIGHT + 4] > 20:
        raise AssertionError(("turned", report["pictures"], len(data)))
    # A green picture with a white part in front of a blue one.
    green, blue = folder / "green.mp4", folder / "blue.png"
    run(*FF, "-f", "lavfi", "-i", f"color=0x00FF00:size={WIDTH}x{HEIGHT}:rate=25:duration=1", "-vf",
        "drawbox=x=40:y=24:w=80:h=48:color=white:t=fill,scale=out_color_matrix=bt709:out_range=limited,format=yuv420p,setparams=colorspace=bt709:range=limited", *X264, green)
    run(*FF, "-f", "lavfi", "-i", f"color=0x0000FF:size={WIDTH}x{HEIGHT}", "-frames:v", "1", blue)
    convert(green, output, f"chroma_key input={blue}")
    picture = planes(output)[5]
    near([picture[0][10], picture[1][10], picture[2][10]], code_of((0, 0, 1)), 2, "the background")
    near([picture[0][48 * WIDTH + 80]], [235], 2, "the front")
    refused(green, output, f"chroma_key input={white}")
    refused(green, output, f"overlay input={white} x=160")
    refused(green, output, f"overlay input={white} y=-16")


def check_shapes(folder):
    """Filters that move samples, where the result is known."""
    source, output = folder / "dot.mp4", folder / "o.mp4"
    run(*FF, "-f", "lavfi", "-i", f"color=black:size={WIDTH}x{HEIGHT}:rate=25:duration=0.4", "-vf", "drawbox=x=100:y=20:w=20:h=12:color=white:t=fill", *X264, source)

    def box(text):
        """The box around what is light."""
        convert(source, output, text)
        y = planes(output)[4][0]
        places = [(at % WIDTH, at // WIDTH) for at, value in enumerate(y) if value > 125]
        return [f([place[i] for place in places]) for i in (0, 1) for f in (min, max)]
    near(box("rotate angle=180"), (40, 59, 64, 75), 1, "turned by half")
    near(box("scroll x=10 y=6"), (110, 129, 26, 37), 1, "scrolled")
    near(box("dilate"), (99, 120, 19, 32), 1, "dilated")
    near(box("erode"), (101, 118, 21, 30), 1, "eroded")
    light = sum(planes(source)[4][0]) - 16 * WIDTH * HEIGHT
    for text in ("box_blur radius=3", "gaussian_blur radius=4 sigma=2"):
        convert(source, output, text)
        # A blur spreads the light and loses none.
        near([(sum(planes(output)[4][0]) - 16 * WIDTH * HEIGHT) / light], [1], 0.03, text)
    table = folder / "a table.cube"
    table.write_text("LUT_3D_SIZE 2\n" + "".join(f"{1 - r} {g} {b}\n" for b in (0, 1) for g in (0, 1) for r in (0, 1)))
    code = flat(folder / "flat.mp4", (0.2, 0.5, 0.8))
    convert(folder / "flat.mp4", output, f'lut file="{table}"')
    r, g, b = rgb_of(code)
    near([plane[0] for plane in planes(output)[3]], code_of((1 - r, g, b)), 1.2, "table")


def check_noise(folder):
    """Each picture has other noise, and the same request gives the same."""
    flat(folder / "flat.mp4", (0.5, 0.5, 0.5))
    found = []
    for _ in range(2):
        convert(folder / "flat.mp4", folder / "o.mp4", "noise amplitude=20 seed=7")
        found.append((folder / "o.mp4").read_bytes())
    pictures = [picture[0] for picture in planes(folder / "o.mp4")]
    if found[0] != found[1] or len(set(pictures)) != len(pictures):
        raise AssertionError("the noise")
    spread = [max(picture) - min(picture) for picture in pictures]
    if min(spread) < 20 or max(spread) > 50:
        raise AssertionError(("the noise", spread))


def check_all(folder):
    """Each filter that is listed can be used as the list says."""
    source, output = folder / "a.mp4", folder / "o.mp4"
    sample(source, 0.4, "-f", "lavfi", "-i", "sine=f=440:d=0.4", "-c:a", "aac", "-ac", "2")
    picture, table = folder / "p.png", folder / "t.cube"
    run(*FF, "-i", source, "-frames:v", "1", picture)
    table.write_text("LUT_1D_SIZE 2\n0 0 0\n1 1 1\n")
    listed = json.loads(subprocess.run([ROOT / "target/release/convert", "--list-filters"], capture_output=True, check=True).stdout)
    values = {"input": picture, "file": table, "length": 0.2, "milliseconds": 50, "from": 0.1, "to": 0.3}
    counted = {}
    for kind in ("filters", "sound_filters"):
        for entry in listed[kind]:
            words = [entry["name"]]
            for argument in entry["arguments"]:
                name = argument["name"]
                value = values.get(name, argument.get("default"))
                if name == "input" and entry["name"] == "mix":
                    value = source
                words.append(f'{name}="{value}"')
            pair = {"filters": ([" ".join(words)], ()), "sound_filters": ((), [" ".join(words)])}[kind]
            report = convert(source, output, *pair[0], sound=pair[1])
            section = report["pictures" if kind == "filters" else "sound"]
            if section["filters"] != entry["name"] or section["action"] != "encoded" or not report["verified"]:
                raise AssertionError((words, section))
            counted[kind] = counted.get(kind, 0) + 1
    if counted != {"filters": 53, "sound_filters": 33}:
        raise AssertionError(counted)


def check_refused(folder):
    source, output = folder / "a.mp4", folder / "o.mp4"
    sample(source, 1, "-f", "lavfi", "-i", "sine=f=440:d=1", "-c:a", "aac")
    for text in ("", "nothing", "brightness amount=1", "brightness offset=a", "brightness offset=2e9", "brightness offset", "brightness offset=0 offset=0",
                 'brightness offset="0', "brightness from=1", "brightness from=0.5 to=0.5", "brightness from=-1", "brightness from=nan", "fade_in", "fade_in length=0",
                 "fade_in length=1 to=2", "fade_out length=1 from=0", "fade_out length=1.5", "fade_in length=1 amount=1", "overlay", "lut", "lut file", "noise matrix=bt709",
                 "rotate fill0=1", "noise amplitude=256", "convert_color", "levels black=1 white=0", "perspective m22=0"):
        refused(source, output, text)
    for text in ("", "nothing", "brightness", "highpass hz=a", "highpass hz=30000", "echo", "echo milliseconds=0", "echo frames=3 milliseconds=3", "mix", "mix gain=3",
                 "fade_in", "fade_in length=1.5", "lowpass from=0.500001 to=0.500002", "fade_in length=1 gain=1", "fade_out length=2", "tremolo from=1.5", "width width=2", "resample rate=8000", "quantize bits=8"):
        refused(source, output, sound=[text])
    for text in (f"overlay input={folder / 'none.png'}", f"lut file={folder / 'none'}"):
        refused(source, output, text, code="file_not_found")
    table = folder / "bad.cube"
    table.write_bytes(b"\xff\xfe")
    refused(source, output, f"lut file={table}", code="invalid_bitstream")
    # Nothing that a filter reads may be overwritten.
    picture = folder / "p.png"
    run(*FF, "-i", source, "-frames:v", "1", picture)
    kept = picture.read_bytes()
    done = subprocess.run([ROOT / "target/release/convert", source, "--output", picture, "--overwrite", "--filter", f"overlay input={picture}"], capture_output=True)
    if done.returncode != 1 or json.loads(done.stderr)["error"]["code"] != "output_is_input" or picture.read_bytes() != kept:
        raise AssertionError(done)


def heard(path, channels):
    """The samples of each channel."""
    data = run("ffmpeg", "-v", "error", "-i", path, "-map", "0:a:0", "-f", "f32le", "-c:a", "pcm_f32le", "-")
    values = struct.unpack(f"<{len(data) // 4}f", data)
    return [values[channel::channels] for channel in range(channels)]


def level(samples, frequency, rate, begin, end):
    """The amplitude of a tone between two times."""
    part = samples[round(begin * rate):round(end * rate)]
    c = sum(value * math.cos(2 * math.pi * frequency * i / rate) for i, value in enumerate(part))
    s = sum(value * math.sin(2 * math.pi * frequency * i / rate) for i, value in enumerate(part))
    return 2 * math.hypot(c, s) / len(part)


def decibels(ratio):
    return 20 * math.log10(max(ratio, 1e-9))


def tones(path, expression, rate=48000, seconds=3, codec=("-c:a", "aac", "-b:a", "256k"), *options):
    run(*FF, "-f", "lavfi", "-i", f"aevalsrc={expression}:s={rate}:d={seconds}", *options, *codec, path)


def check_sound(folder):
    """Levels of tones behind the filters, where theory says what they are."""
    source, output = folder / "a.m4a", folder / "o.m4a"
    tones(source, "0.1*sin(200*2*PI*t)+0.1*sin(1000*2*PI*t)+0.1*sin(5000*2*PI*t)|0.05*sin(3000*2*PI*t)")
    count = len(heard(source, 2)[0])

    def levels(text, begin=1.0, end=1.5):
        report = convert(source, output, sound=[text])
        left, right = heard(output, 2)
        if report["sound"]["filters"] != text.split()[0] or abs(len(left) - count) > 1024 or report["sound"]["gain_db"] != 0:
            raise AssertionError((text, report["sound"], len(left), count))
        return [decibels(level(left, hz, 48000, begin, end) / 0.1) for hz in (200, 1000, 5000)] + [decibels(level(right, 3000, 48000, begin, end) / 0.05)]

    def butterworth(hz, corner, is_high):
        # The bilinear transform bends the frequencies.
        ratio = math.tan(math.pi * hz / 48000) / math.tan(math.pi * corner / 48000)
        return -10 * math.log10(1 + (1 / ratio if is_high else ratio) ** 4)
    asked = (200, 1000, 5000, 3000)
    near(levels("lowpass hz=1000"), [butterworth(hz, 1000, False) for hz in asked], 0.3, "lowpass")
    near(levels("highpass hz=1000"), [butterworth(hz, 1000, True) for hz in asked], 0.5, "highpass")
    near(levels("peak_eq hz=1000 q=4 gain=6")[:2], [0, 6], 0.3, "peak_eq")
    near(levels("low_shelf hz=600 gain=-12")[:1] + levels("low_shelf hz=600 gain=-12")[2:3], [-12, 0], 0.4, "low_shelf")
    near(levels("lowpass hz=1000 from=2"), [0] * 4, 0.3, "before it begins")
    near(levels("lowpass hz=1000 to=0.9"), [0] * 4, 0.3, "behind its end")
    for text, time, gain in (("fade_in length=2", 1.0, 0.5), ("fade_in length=1 from=1", 1.5, 0.5), ("fade_in length=1 from=1", 0.5, 0), ("fade_out length=2", 2.0, 0.5),
                             ("fade_out length=1 to=2", 1.5, 0.5), ("fade_out length=1 to=2", 2.5, 0)):
        convert(source, output, sound=[text])
        found = level(heard(output, 2)[0], 1000, 48000, time - 0.05, time + 0.05) / 0.1
        near([found], [gain], 0.02, text)
    # Filters follow each other.
    convert(source, output, sound=["highpass hz=1000", "fade_out length=0.5 to=2", "fade_in length=0.5"])
    near([level(heard(output, 2)[0], 5000, 48000, *time) / 0.1 for time in ((0.2, 0.3), (1, 1.5), (1.7, 1.8), (2.1, 2.5))], [0.5, 1, 0.5, 0], 0.03, "three filters")
    # A vibrato changes the pitch and keeps the level, because nothing of the dry sound is left.
    tones(folder / "one.m4a", "0.1*sin(1000*2*PI*t)")
    convert(folder / "one.m4a", output, sound=["vibrato hz=5 depth=0.5"])
    (single,) = heard(output, 1)
    loud = [max(single[at:at + 480]) for at in range(24000, 96000, 480)]
    near([min(loud), max(loud)], [0.1, 0.1], 0.004, "the level of a vibrato")
    periods = [at for at in range(24000, 96000) if single[at - 1] < 0 <= single[at]]
    pitch = [48000 * 20 / (periods[i + 20] - periods[i]) for i in range(len(periods) - 20)]
    # The delay swings by 3 ms, 5 times in a second.
    swing = 1000 * 0.0015 * 2 * math.pi * 5
    near([min(pitch), max(pitch)], [1000 / (1 + swing / 1000), 1000 * (1 + swing / 1000)], 6, "the pitch of a vibrato")
    # Overloads are repaired where the filter works, and harmless elsewhere.
    tones(folder / "over.wav", "if(between(n\\,48000\\,48100)+between(n\\,96000\\,96002)\\,1\\,0.1)", codec=("-c:a", "pcm_f32le"))
    run(*FF, "-i", folder / "over.wav", "-c:a", "flac", "-sample_fmt", "s32", folder / "over.flac")
    refused(folder / "over.flac", output, sound=["declip limit=0.9"], code="unsupported_format")
    convert(folder / "over.flac", output, sound=["declip limit=0.9 from=1.5"])
    (single,) = heard(output, 1)
    if max(single[48000:48100]) < 0.8 or max(single[95000:97000]) > 0.15:
        raise AssertionError((max(single[48000:48100]), max(single[95000:97000])))
    # A frequency that a filter of ffmpeg has as well.
    convert(source, output, sound=["peak_eq hz=3000 q=1 gain=-9"])
    run(*FF, "-i", source, "-af", "equalizer=f=3000:t=q:w=1:g=-9", "-b:a", "256k", folder / "ff.m4a")
    near([decibels(level(heard(output, 2)[c], hz, 48000, 1, 1.5) / level(heard(folder / "ff.m4a", 2)[c], hz, 48000, 1, 1.5)) for c, hz in ((0, 1000), (0, 5000), (1, 3000))], [0] * 3, 0.1, "equalizer")


def check_mix(folder):
    """A second sound of another rate and with other channels, and when it is heard."""
    source, output = folder / "a.m4a", folder / "o.m4a"
    tones(source, "0.1*sin(1000*2*PI*t)|0.1*sin(1500*2*PI*t)")
    others = {"mono.wav": ("0.2*sin(440*2*PI*t)", 44100, ("-c:a", "pcm_s24le")), "stereo.mp3": ("0.2*sin(440*2*PI*t)|0.2*sin(440*2*PI*t)", 32000, ("-c:a", "libmp3lame", "-b:a", "192k")),
              "eight.wav": ("0.2*sin(440*2*PI*t)", 48000, ("-c:a", "pcm_u8")), "b c.flac": ("0.2*sin(440*2*PI*t)|0.2*sin(440*2*PI*t)", 96000, ("-c:a", "flac"))}
    for name, (expression, rate, codec) in others.items():
        tones(folder / name, expression, rate, 1, codec)
        convert(source, output, sound=[f'mix input="{folder / name}" gain=-6 from=0.75'])
        # An encoder can have changed the level.
        loud = level(heard(folder / name, 1 if "|" not in expression else 2)[0], 440, rate, 0.1, 0.9)
        left, right = heard(output, 2)
        for channel, own in ((left, 1000), (right, 1500)):
            # The second sound lasts from 0.75 s to 1.75 s.
            found = [level(channel, 440, 48000, *time) for time in ((0.5, 0.7), (0.8, 1.7), (1.8, 2.5))] + [level(channel, own, 48000, 0.5, 2.5)]
            near([*found, loud], [0, loud * 10 ** (-6 / 20), 0, 0.1, 0.2], 0.007, (name, own))
            near(found[1:2], [loud * 10 ** (-6 / 20)], 0.001, name)
    convert(source, output, sound=[f"mix input={folder / 'mono.wav'} to=0.5"])
    near([level(heard(output, 2)[0], 440, 48000, *time) for time in ((0.1, 0.4), (0.6, 0.9))], [0.2, 0], 0.003, "to")
    # A longer sound ends with the movie, and its left and right become one channel.
    tones(folder / "long.wav", "0.3*sin(440*2*PI*t)|0.1*sin(440*2*PI*t)", 48000, 20, ("-c:a", "pcm_s16le"))
    tones(folder / "mono.m4a", "0.1*sin(1000*2*PI*t)", codec=("-c:a", "aac", "-b:a", "128k"))
    convert(folder / "mono.m4a", output, sound=[f"mix input={folder / 'long.wav'}"])
    (single,) = heard(output, 1)
    near([level(single, 440, 48000, 1, 2)], [0.2], 0.003, "one channel")
    if abs(len(single) - 3 * 48000) > 1024:
        raise AssertionError(len(single))
    # The second sound begins exactly when it should: a click of it meets one of the movie.
    tones(folder / "click.wav", "if(eq(n\\,0)\\,0.5\\,0)", 48000, 1, ("-c:a", "pcm_s16le"))
    tones(folder / "silent.m4a", "0*t")
    convert(folder / "silent.m4a", output, sound=[f"mix input={folder / 'click.wav'} from=1"])
    (single,) = heard(output, 1)
    place = max(range(len(single)), key=lambda at: abs(single[at]))
    near([place], [48000], 1, "the click")
    convert(folder / "silent.m4a", output, sound=[f"mix input={folder / 'click.wav'} from=1", "delay milliseconds=250 wet=0.5"])
    (single,) = heard(output, 1)
    place = max(range(50000, len(single)), key=lambda at: abs(single[at]))
    near([place, abs(single[place] / single[48000])], [60000, 0.5], 1, "the delay")
    # What lies behind a pause of the second sound is not heard earlier. Times that contradict
    # the rate everywhere are refused.
    tones(folder / "click.wav", "if(eq(n\\,120000)\\,0.5\\,0)", codec=("-c:a", "pcm_s16le"))
    run(*FF, "-i", folder / "click.wav", "-af", "aselect=not(between(t\\,1\\,2))", "-c:a", "pcm_s16le", folder / "gap.mkv")
    convert(folder / "silent.m4a", output, sound=[f"mix input={folder / 'gap.mkv'}"])
    (single,) = heard(output, 1)
    near([max(range(len(single)), key=lambda at: abs(single[at]))], [120000], 48, "behind a pause")
    run(*FF, "-i", folder / "silent.m4a", "-c", "copy", "-bsf:a", "setts=ts=TS*3/2", folder / "slow.m4a")
    refused(folder / "silent.m4a", output, sound=[f"mix input={folder / 'slow.m4a'}"], code="mismatch")


def check_late(folder):
    """The times are those of the movie, also if its sound begins later than its pictures."""
    source, output = folder / "late.mp4", folder / "o.mp4"
    tones(folder / "a.m4a", "0.1*sin(1000*2*PI*t)")
    sample(folder / "p.mp4", 4)
    run(*FF, "-i", folder / "p.mp4", "-itsoffset", "1", "-i", folder / "a.m4a", "-c", "copy", source)
    convert(source, output, sound=["fade_in length=1 from=2", "fade_out length=0.5"])
    (samples,) = heard(output, 1)
    # ffmpeg keeps the frame that only prepares the decoder, and so the sound begins a little earlier.
    start = float(run("ffprobe", "-v", "error", "-select_streams", "a", "-show_entries", "stream=start_time", "-of", "csv=p=0", source))
    end = start + len(heard(source, 1)[0]) / 48000
    near([start, end], [1, 4], 0.03, "the source")
    places = [(time - 0.05 - start, time + 0.05 - start) for time in (1.9, 2.5, 3.2, end - 0.25)]
    near([level(samples, 1000, 48000, *place) / 0.1 for place in places], [0, 0.5, 1, 0.5], 0.02, "late")
    refused(source, output, sound=["lowpass to=0.9"])
    # What a second sound has before the sound of the movie begins is not heard later.
    tones(folder / "click.wav", "if(eq(n\\,72000)\\,0.5\\,0)", codec=("-c:a", "pcm_s16le"))
    convert(source, output, sound=["lowpass hz=100", f"mix input={folder / 'click.wav'}"])
    (samples,) = heard(output, 1)
    place = max(range(len(samples)), key=lambda at: abs(samples[at]))
    near([start + place / 48000], [1.5], 0.0015, "the click behind the beginning")


def check_peaks(folder):
    """Filters can raise the sound above full scale, which is not written without a word."""
    source, output = folder / "a.m4a", folder / "o.m4a"
    tones(source, "0.5*sin(1000*2*PI*t)")
    refused(source, output, sound=["peak_eq hz=1000 gain=12"], code="target_unreachable")
    report = program("convert", source, "--output", output, "--overwrite", "--sound-filter", "peak_eq hz=1000 gain=12", "--gain", "-10")
    near([report["sound"]["output_true_peak_dbtp"], report["sound"]["input_true_peak_dbtp"]], [-4, -6], 0.3, "peaks")
    report = program("convert", source, "--output", output, "--overwrite", "--sound-filter", "peak_eq hz=1000 gain=12", "--loudness", "-20")
    near([report["sound"]["output_lufs"]], [-20], 0.1, "loudness behind the filters")


TESTS = (check_colors, check_times, check_overlay, check_shapes, check_noise, check_all, check_refused, check_sound, check_mix, check_late, check_peaks)


def main():
    wanted = [test for test in TESTS if not sys.argv[1:] or test.__name__ in sys.argv[1:]]
    subprocess.run(["cargo", "build", "--release", "--bins"], cwd=ROOT, check=True, capture_output=True)
    failed = []

    def one(test):
        with tempfile.TemporaryDirectory() as folder:
            try:
                test(Path(folder))
            except Exception as error:  # noqa: BLE001
                failed.append(test.__name__)
                return f"[FAIL] {test.__name__}: {type(error).__name__}: {str(error)[:1500]}"
        return f"[OK] {test.__name__}"
    with ThreadPoolExecutor(4) as pool:
        for line in pool.map(one, wanted):
            print(line, flush=True)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
