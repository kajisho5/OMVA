"""Picture files that probe, analyze and frame read, and that frame writes: TIFF, BMP, TGA,
the formats of Netpbm, QOI, DPX, OpenEXR, Radiance, DDS, PCX, SGI, PSD, JPEG-LS, ICO, XBM and
XPM. ffmpeg makes the sources and reads the results. Only files with known bytes stand for
what ffmpeg does not write."""
import json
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
SIZES = ((64, 48), (37, 23))
# Each format with the layouts of pixels that ffmpeg writes to it, and the name of its codec.
SOURCES = {
    "bmp": ("bmp", "bgr24 bgra gray pal8 monob"),
    "tiff": ("tiff", "rgb24 rgba gray gray16le rgb48le rgba64le pal8 monob monow ya8"),
    "tga": ("targa", "bgr24 bgra gray pal8"),
    "pbm": ("pbm", "monow"),
    "pgm": ("pgm", "gray gray16be"),
    "ppm": ("ppm", "rgb24 rgb48be"),
    "pam": ("pam", "rgb24 rgba gray ya8 rgb48be rgba64be monob"),
    "pfm": ("pfm", "gbrpf32le"),
    "qoi": ("qoi", "rgb24 rgba"),
    "dpx": ("dpx", "rgb24 rgba abgr gray gbrp10le gbrp12le rgb48le rgba64le gbrap10le gbrap12le"),
    "pcx": ("pcx", "rgb24 gray pal8 monob"),
    "sgi": ("sgi", "rgb24 rgba gray rgb48be rgba64be"),
    "jls": ("jpegls", "rgb24 gray"),
    "xbm": ("xbm", "monow"),
}
WRITTEN = "bmp tiff tga ppm pam qoi dpx exr dds pcx sgi psd jls ico xpm".split()
WITH_ALPHA = "bmp tiff tga pam qoi dpx exr dds sgi psd ico".split()


def pixels(path):
    """R, G, B and A with 8 bits, rounded without noise."""
    exact = "scale=sws_flags=accurate_rnd+full_chroma_int+bitexact:sws_dither=none"
    return run("ffmpeg", "-v", "error", "-i", path, "-vf", exact, "-frames:v", "1", "-pix_fmt", "rgba", "-f", "rawvideo", "-")


def light(path, count):
    """The values of sRGB (IEC 61966-2-1) for the amounts of light that ffmpeg reads."""
    form = run("ffprobe", "-v", "error", "-show_entries", "stream=pix_fmt", "-of", "csv=p=0", path).decode().strip(" ,\n")
    data = run("ffmpeg", "-v", "error", "-i", path, "-frames:v", "1", "-f", "rawvideo", "-")
    width = {"16le": 2, "32le": 4}[form[-4:]]
    values = struct.unpack(f"<{len(data) // width}{'e' if width == 2 else 'f'}", data)
    planes = [values[at:at + count] for at in range(0, len(values), count)]
    curve = lambda v: round(255 * (12.92 * v if v <= 0.0031308 else 1.055 * v ** (1 / 2.4) - 0.055))
    bound = lambda v: min(1.0, max(0.0, v))
    alpha = [round(255 * bound(v)) for v in planes[3]] if len(planes) > 3 else [255] * count
    # Colours are multiplied by their opacity there.
    part = lambda p, i: planes[p][i] / (planes[3][i] or 1) if len(planes) > 3 else planes[p][i]
    return bytes(value for i in range(count) for value in (*(curve(bound(part(p, i))) for p in (2, 0, 1)), alpha[i]))


def refused(name, *args, code=None):
    """A program that says why, in a form that programs read."""
    r = subprocess.run([ROOT / "target/release" / name, *args], capture_output=True, text=True, timeout=60)
    if r.returncode != 1 or not json.loads(r.stderr)["error"]["message"] or r.stdout:
        raise AssertionError((name, args, r.returncode, r.stdout[:300], r.stderr[:300]))
    if code not in (None, json.loads(r.stderr)["error"]["code"]):
        raise AssertionError((name, args, code, r.stderr[:300]))


def near(a, b, most, what):
    if len(a) != len(b) or not a or max(abs(x - y) for x, y in zip(a, b)) > most:
        raise AssertionError((what, len(a), len(b), max((abs(x - y) for x, y in zip(a, b)), default=None)))


def frame(path, folder, *names):
    """The pixels that frame takes out, and its report."""
    png = folder / f"{path.name}.png"
    report = program("frame", path, "--output", png, "--overwrite")["frame"]
    return pixels(png), report


def check_reading(ending, layout, size, folder):
    codec, path = SOURCES[ending][0], folder / f"{layout}-{size[0]}.{ending}"
    run(*FF, "-f", "lavfi", "-i", f"testsrc=s={size[0]}x{size[1]}:r=1:d=1", "-frames:v", "1", "-update", "1", "-pix_fmt", layout, path)
    found, report = frame(path, folder)
    # Monochrome, 16 and 10 bits: rounding may differ by one.
    near(found, pixels(path), 1, path.name)
    stream = program("probe", path)["streams"][0]
    if (report["codec_name"], stream["codec_name"], stream["width"], stream["height"]) != (codec, codec, *size):
        raise AssertionError((path.name, report, stream))
    program("analyze", path)
    return 1


def check_writing(ending, folder):
    count = 61 * 43
    for name, has_alpha in (("color.png", False), ("clear.png", True)):
        source, out = folder / name, folder / f"{name}.{ending}"
        if has_alpha and ending not in WITH_ALPHA:
            refused("frame", source, "--output", out, code="unsupported_output")
            continue
        program("frame", source, "--output", out)
        expected = pixels(source)
        if ending == "exr":
            # Nothing is left of a colour that is multiplied by an opacity of 0.
            expected = b"".join(pixel if pixel[3] else bytes(4) for pixel in (expected[at:at + 4] for at in range(0, len(expected), 4)))
        near(light(out, count) if ending == "exr" else pixels(out), expected, 0, out.name)
        if frame(out, folder)[0] != expected:
            raise AssertionError((out.name, "read again"))
    return 1


def tiff(entries, data):
    """A TIFF file of 4 x 2 gray pixels with these other fields (tag, type, count, value)."""
    fields = {256: (3, 1, 4), 257: (3, 1, 2), 258: (3, 1, 8), 259: (3, 1, 1), 262: (3, 1, 1), 273: (4, 1, 8), 277: (3, 1, 1), 278: (3, 1, 2), 279: (4, 1, 8)}
    fields.update(entries)
    at = 8 + len(data)
    listed = b"".join(struct.pack("<HHII", tag, *field) for tag, field in sorted(fields.items()))
    return b"II*\0" + struct.pack("<I", at) + data + struct.pack("<H", len(fields)) + listed + bytes(4)


def check_facts(folder):
    """What a file says apart from its pixels."""
    gray = bytes(range(0, 240, 30))
    path = folder / "facts.tiff"
    # Twice as many pixels across as down for the same length: they are half as wide.
    path.write_bytes(tiff({282: (5, 1, 16), 283: (5, 1, 24)}, gray + struct.pack("<4I", 144, 1, 72, 1)))
    stream = program("probe", path)["streams"][0]
    if (stream["display_width"], stream["display_height"]) != (2, 2):
        raise AssertionError(stream)
    # Rows from the right to the left, columns from the top: turned to the right.
    path.write_bytes(tiff({274: (3, 1, 6)}, gray))
    found, report = frame(path, folder)
    turned = [gray[4 * (1 - x) + y] for y in range(4) for x in range(2)]
    if list(found[::4]) != turned or (report["width"], report["height"]) != (2, 4):
        raise AssertionError((list(found[::4]), turned))
    path.write_bytes(tiff({34675: (7, 4, 0)}, gray))
    if "ICC profile" not in str(frame(path, folder)[1]["left_out"]):
        raise AssertionError("the profile is not named")

    # Radiance: 1.0, 0.18, 2.0 and 0 of light are 255, 118, 255 and 0 of sRGB.
    rgbe = bytes([128, 128, 128, 129, 184, 184, 184, 126, 128, 128, 128, 130, 0, 0, 0, 0])
    path = folder / "light.hdr"
    path.write_bytes(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\nEXPOSURE=2\n\n-Y 1 +X 4\n" + rgbe)
    found, report = frame(path, folder)
    if list(found[::4]) != [255, 118, 255, 0]:
        raise AssertionError(list(found[::4]))
    notes = str(report["left_out"])
    if "EXPOSURE" not in notes or "the largest is 2.000" not in notes:
        raise AssertionError(notes)

    # A DPX picture with logarithms of light is not shown as if it had none.
    path = folder / "log.dpx"
    run(*FF, "-f", "lavfi", "-i", "testsrc=s=64x48:r=1:d=1", "-frames:v", "1", "-update", "1", "-pix_fmt", "gbrp10le", path)
    data = bytearray(path.read_bytes())
    data[801] = 3
    path.write_bytes(data)
    refused("frame", path, "--output", folder / "never.png")


def exr(data, shown, channels, values):
    """An OpenEXR picture with real numbers and these windows. `values`: row by row, in each row channel by channel."""
    attribute = lambda name, kind, d: name + b"\0" + kind + b"\0" + struct.pack("<I", len(d)) + d
    listed = b"".join(name + b"\0" + struct.pack("<4I", 2, 0, 1, 1) for name in channels) + b"\0"
    head = b"\x76\x2f\x31\x01\2\0\0\0" + b"".join((
        attribute(b"channels", b"chlist", listed), attribute(b"compression", b"compression", b"\0"),
        attribute(b"dataWindow", b"box2i", struct.pack("<4i", *data)), attribute(b"displayWindow", b"box2i", struct.pack("<4i", *shown)),
        attribute(b"lineOrder", b"lineOrder", b"\0"), attribute(b"pixelAspectRatio", b"float", struct.pack("<f", 1)),
        attribute(b"screenWindowCenter", b"v2f", bytes(8)), attribute(b"screenWindowWidth", b"float", struct.pack("<f", 1)))) + b"\0"
    rows = data[3] - data[1] + 1
    size = len(values) * 4 // rows
    places = [len(head) + 8 * rows + row * (size + 8) for row in range(rows)]
    lines = [struct.pack("<iI", data[1] + row, size) + struct.pack(f"<{size // 4}f", *values[row * size // 4:(row + 1) * size // 4]) for row in range(rows)]
    return head + struct.pack(f"<{rows}Q", *places) + b"".join(lines)


def dpx(bits, samples, transfer=2, black=0xFFFFFFFF, white=0xFFFFFFFF):
    """A DPX picture with one row of gray."""
    d = bytearray(2048)
    for at, value in ((0, 0x53445058), (4, 2048), (16, 2048 + len(samples)), (768, 1), (772, 8 * len(samples) // bits), (776, 1),
                      (784, black), (792, white), (800, 6 << 24 | transfer << 16 | bits), (808, 2048)):
        struct.pack_into(">I", d, at, value)
    return bytes(d) + samples


def check_meaning(folder):
    """What the numbers of a file stand for."""
    def look(name, data, expected, *notes, step=4):
        path = folder / name
        path.write_bytes(data)
        found, report = frame(path, folder)
        left_out = report.get("left_out") or []
        if list(found[::step]) != expected or len(left_out) != len(notes) or not all(note in str(left_out) for note in notes):
            raise AssertionError((name, list(found[::step]), expected, left_out))

    # Samples with 32 bits are real numbers (SMPTE 268M), here amounts of light.
    look("real.dpx", dpx(32, struct.pack(">3f", 0, 0.5, 1)), [0, 188, 255])
    look("real-video.dpx", dpx(32, struct.pack(">3f", 0, 0.5, 1), 6), [0, 128, 255], "real numbers")
    # Black and white have codes of their own.
    look("range.dpx", dpx(16, struct.pack(">4H", 4096, 32768, 61440, 65535), 6, 4096, 61440), [0, 128, 255, 255], "the largest is 1.071")

    # White at half of the opacity is stored as half of the light.
    half = exr((0, 0, 1, 0), (0, 0, 1, 0), (b"A", b"B", b"G", b"R"), [0.5, 1, 0.5, 1, 0.5, 1, 0.5, 1])
    look("half.exr", half, [255, 255, 255, 128, 255, 255, 255, 255], step=1)
    # Two samples in the middle of four pixels, and then more of them than are shown.
    look("window.exr", exr((11, 20, 12, 20), (10, 20, 13, 20), (b"Y",), [1, 1]), [0, 255, 255, 0])
    look("over.exr", exr((-1, 0, 2, 0), (0, 0, 1, 0), (b"Y",), [0, 1, 0, 1]), [255, 0], "outside of the display window")
    look("left.exr", exr((-1, 0, 1, 0), (0, 0, 1, 0), (b"Y",), [0, 1, 0]), [255, 0], "outside of the display window")
    clear = exr((1, 0, 1, 0), (0, 0, 1, 0), (b"A", b"Y"), [1, 1])
    look("clear.exr", clear, [0, 0, 0, 0, 255, 255, 255, 255], step=1)

    # A channel behind the colours is the opacity only if the number of layers is negative.
    def psd(layers):
        return (b"8BPS\0\1" + bytes(6) + struct.pack(">HIIHH", 2, 1, 2, 8, 1) + bytes(8) + struct.pack(">I", len(layers)) + layers
                + b"\0\0" + bytes([100, 200, 0, 255]))

    look("selection.psd", psd(b""), [100, 100, 100, 255, 200, 200, 200, 255], "a further channel", step=1)
    look("opacity.psd", psd(struct.pack(">Ih", 2, -1)), [100, 100, 100, 0, 200, 200, 200, 255], "layers", step=1)

    # The header says whether the fourth byte is the opacity.
    tga = lambda flags: bytes([0, 0, 2] + 9 * [0] + [2, 0, 1, 0, 32, 32 | flags]) + bytes([1, 2, 3, 0, 4, 5, 6, 128])
    look("no-opacity.tga", tga(0), [3, 2, 1, 255, 6, 5, 4, 255], "fourth byte", step=1)
    look("opacity.tga", tga(8), [3, 2, 1, 0, 6, 5, 4, 128], step=1)

    # Gray 55, once as a value of sRGB and once as an amount of light.
    qoi = lambda space: b"qoif" + struct.pack(">IIBB", 1, 1, 3, space) + bytes([254, 55, 55, 55]) + bytes(7) + b"\1"
    look("values.qoi", qoi(0), [55])
    look("light.qoi", qoi(1), [128])

    # Real numbers of which the file does not say what they are.
    numbers = struct.pack("<6f", 0, 0, 0, 1, 1, 1)
    fields = {256: (3, 1, 2), 257: (3, 1, 1), 258: (3, 3, 32), 262: (3, 1, 2), 277: (3, 1, 3), 279: (4, 1, 24), 339: (3, 3, 38)}
    look("real.tiff", tiff(fields, numbers + struct.pack("<6H", 32, 32, 32, 3, 3, 3)), [0, 255], "real numbers")
    dds = struct.pack("<4s7I44x8I5I", b"DDS ", 124, 0x1007, 1, 2, 0, 0, 0, 32, 4, 0x30315844, 0, 0, 0, 0, 0, 0x1000, 0, 0, 0, 0)
    look("real.dds", dds + struct.pack("<5I8f", 2, 3, 0, 1, 0, 0, 0, 0, 1, 1, 1, 1, 1), [0, 255], "real numbers")


def check_damage(folder):
    """A file without its end, and one that only begins like a picture, are refused."""
    for path in sorted(folder.glob("*-37.*")):
        if path.suffix == ".png":
            continue
        data = path.read_bytes()
        for name, part in (("cut", data[:len(data) * 2 // 3]), ("begin", data[:40] + bytes(60))):
            bad = folder / f"{name}{path.suffix}"
            bad.write_bytes(part)
            for tool, *more in (("probe", bad), ("frame", bad, "--output", folder / "never.png", "--overwrite")):
                refused(tool, *more)
    if (folder / "never.png").exists():
        raise AssertionError("a picture of a damaged file")


def check_colr(folder):
    """frame takes the colours that the container states if the stream states none."""
    size = ("-f", "lavfi", "-i", "testsrc=s=128x96:r=5:d=1", "-c:v", "libx264", "-pix_fmt", "yuv420p")
    stated, silent = folder / "stated.mp4", folder / "silent.mp4"
    run(*FF, *size, "-vf", "scale=out_color_matrix=bt709,setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709", "-movflags", "+write_colr", stated)
    run(*FF, "-i", stated, "-c", "copy", "-bsf:v", "h264_metadata=matrix_coefficients=2:colour_primaries=2:transfer_characteristics=2", "-movflags", "+write_colr", silent)
    if b"colrnclx\x00\x01\x00\x01\x00\x01" not in silent.read_bytes():
        raise AssertionError("the source states no colours")
    if frame(silent, folder)[0] != frame(stated, folder)[0]:
        raise AssertionError("colr was ignored")


def main():
    subprocess.run(["cargo", "build", "--release"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        picture = ("-f", "lavfi", "-i", "testsrc=s=61x43:r=1:d=1")
        run(*FF, *picture, "-frames:v", "1", "-update", "1", "-pix_fmt", "rgb24", folder / "color.png")
        run(*FF, *picture, "-vf", "format=rgba,geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='mod(X*3+Y*5,256)'", "-frames:v", "1", "-update", "1", folder / "clear.png")
        with ThreadPoolExecutor(4) as pool:
            read = [pool.submit(check_reading, ending, layout, size, folder) for ending, (_, layouts) in SOURCES.items() for layout in layouts.split() for size in SIZES]
            print(f"[OK] {sum(job.result() for job in read)} files of ffmpeg read")
            print(f"[OK] {sum(pool.map(lambda ending: check_writing(ending, folder), WRITTEN))} formats written")
        check_facts(folder)
        check_meaning(folder)
        check_damage(folder)
        check_colr(folder)
        print("[OK] facts, damage, and the colours of a container")


if __name__ == "__main__":
    main()
