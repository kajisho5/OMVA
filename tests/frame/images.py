"""Single pictures, movies of JPEG and PNG pictures, JPEG output and pictures
that are shown turned. The PNG and Exif data are put together here, and what
comes out is compared with the pixels that went in, or with what ffmpeg
decodes."""
import json
import os
import struct
import subprocess
import zlib

W, H = 37, 22


def chunk(typ, body):
    return struct.pack(">I", len(body)) + typ + body + struct.pack(">I", zlib.crc32(typ + body))


def png(path, width, height, bits, kind, rows, *extra):
    """A PNG whose rows are given as they are stored, without a filter."""
    data = zlib.compress(b"".join(b"\0" + row for row in rows))
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, bits, kind, 0, 0, 0))
                           + b"".join(extra) + chunk(b"IDAT", data) + chunk(b"IEND", b""))
    return path


def pixel(x, y):
    return (x * 7 % 256, y * 11 % 256, (x * y) % 256)


def turned(pixels, width, height, orientation):
    """What a viewer shows of a picture with an Exif orientation: for every
    place of the shown picture the stored one, from the table of the standard
    (the side on which row 0 and column 0 are seen)."""
    last_x, last_y = width - 1, height - 1
    place = {1: lambda x, y: (x, y), 2: lambda x, y: (last_x - x, y), 3: lambda x, y: (last_x - x, last_y - y),
             4: lambda x, y: (x, last_y - y), 5: lambda x, y: (y, x), 6: lambda x, y: (y, last_y - x),
             7: lambda x, y: (last_x - y, last_y - x), 8: lambda x, y: (last_x - y, x)}[orientation]
    w, h = (height, width) if orientation > 4 else (width, height)
    n = len(pixels) // (width * height)
    out = bytearray()
    for y in range(h):
        for x in range(w):
            a, b = place(x, y)
            out += pixels[(b * width + a) * n:(b * width + a + 1) * n]
    return w, h, bytes(out)


def with_orientation(src, dst, orientation):
    """Put an Exif segment behind the SOI marker."""
    tiff = b"MM\0\x2a\0\0\0\x08" + struct.pack(">HHHIHHI", 1, 0x112, 3, 1, orientation, 0, 0)
    body = b"Exif\0\0" + tiff
    data = open(src, "rb").read()
    open(dst, "wb").write(data[:2] + b"\xff\xe1" + struct.pack(">H", len(body) + 2) + body + data[2:])
    return dst


def ffmpeg(*args):
    r = subprocess.run(["ffmpeg", "-nostdin", "-y", "-v", "error", *args], capture_output=True)
    assert r.returncode == 0, r.stderr.decode()
    return r.stdout


def planes(path, number=0, fmt=None):
    """The planes of one picture as ffmpeg decodes them."""
    return ffmpeg("-i", path, "-vf", f"select=eq(n\\,{number})", "-frames:v", "1", "-f", "rawvideo",
                  *(["-pix_fmt", fmt] if fmt else []), "-")


def largest(a, b):
    return max(abs(x - y) for x, y in zip(a, b)) if len(a) == len(b) else 999


def jpeg_rgb(yuv, w, h, across, down):
    """The full-range conversion of BT.601 in section 6.3."""
    cw, ch = -(-w // across), -(-h // down)
    us, vs = yuv[w * h:w * h + cw * ch], yuv[w * h + cw * ch:]
    out = bytearray()
    for y in range(h):
        for x in range(w):
            at = y // down * cw + x // across
            luma, u, v = yuv[y * w + x], us[at] - 128, vs[at] - 128
            out += bytes(max(0, min(255, value >> 8)) for value in (
                256 * luma + 359 * v + 128, 256 * luma - 88 * u - 183 * v + 128, 256 * luma + 454 * u + 128))
    return bytes(out)


def test(t, tmp):
    out, jpg = os.path.join(tmp, "o_image.png"), os.path.join(tmp, "o_image.jpg")

    def path(name):
        return os.path.join(tmp, name)

    def frame(src, dst, *more):
        r = t.run([t.BIN, src, "--output", dst, "--overwrite", *more])
        return json.loads(r.stdout)["frame"] if r.returncode == 0 else {"error": r.stderr}

    # ---- PNG files: what was put in comes out -------------------------
    colours = b"".join(bytes(pixel(x, y)) for y in range(H) for x in range(W))
    rows = [colours[y * W * 3:(y + 1) * W * 3] for y in range(H)]
    clear = b"".join(bytes(pixel(x, y)) + bytes([x * 6]) for y in range(H) for x in range(W))
    grey = [[(x * 5 + y * 3) % 256 for x in range(W)] for y in range(H)]
    palette = [(i * 16, 255 - i * 16, i * 7) for i in range(16)]
    index = [[(x + y) % 16 for x in range(W + 1)] for y in range(H)]
    deep = [[(x * 1777 + y * 353) % 65536 for x in range(W)] for y in range(H)]
    cases = {
        "rgb": (png(path("rgb.png"), W, H, 8, 2, rows), 3, colours),
        "rgba": (png(path("rgba.png"), W, H, 8, 6, [clear[y * W * 4:(y + 1) * W * 4] for y in range(H)]), 4, clear),
        "opaque rgba": (png(path("opaque.png"), W, H, 8, 6,
                            [b"".join(bytes(pixel(x, y)) + b"\xff" for x in range(W)) for y in range(H)]), 3, colours),
        "grey": (png(path("grey.png"), W, H, 8, 0, [bytes(row) for row in grey]), 3,
                 b"".join(bytes([v] * 3) for row in grey for v in row)),
        "palette": (png(path("palette.png"), W, H, 4, 3,
                        [bytes(row[x] << 4 | row[x + 1] for x in range(0, W + 1, 2)) for row in index],
                        chunk(b"PLTE", b"".join(map(bytes, palette)))), 3,
                    b"".join(bytes(palette[v]) for row in index for v in row[:W])),
        "16 bits": (png(path("deep.png"), W, H, 16, 0, [struct.pack(f">{W}H", *row) for row in deep]), 3,
                    b"".join(bytes([(2 * 255 * v + 65535) // (2 * 65535)] * 3) for row in deep for v in row)),
    }
    narrow = [bytes(16 + v * 219 // 255 for v in row) for row in rows]
    cases["narrow range"] = (png(path("narrow.png"), W, H, 8, 2, narrow, chunk(b"cICP", bytes([1, 1, 0, 0]))), 3,
                             bytes(max(0, min(255, 298 * (v - 16) + 128 >> 8)) for row in narrow for v in row))
    for name, (src, channels, pixels) in cases.items():
        report = frame(src, out)
        got = t.read_png(out) if "error" not in report else None
        t.check(f"png {name}: the pixels that went in", got and got[:4] == (W, H, channels, pixels), str(report)[:300])
        t.check(f"png {name}: report", report.get("codec_name") == "png" and "end_time" not in report
                and report["is_transparent"] == (channels == 4) and report["output_format"] == "png", str(report)[:300])

    # ---- JPEG files, for each subsampling and orientation ---------------
    source = ["-f", "lavfi", "-i", "testsrc2=size=70x50:rate=10:duration=0.5"]
    for fmt, across, down in (("yuvj420p", 2, 2), ("yuvj422p", 2, 1), ("yuvj444p", 1, 1)):
        src = path(fmt + ".jpg")
        ffmpeg(*source, "-frames:v", "1", "-pix_fmt", fmt, "-q:v", "2", "-update", "1", src)
        report = frame(src, out)
        want = jpeg_rgb(planes(src), 70, 50, across, down)
        # Decoders may differ by one in a sample, which the conversion makes up to 3.
        t.check(f"jpeg {fmt}: as ffmpeg decodes it", "error" not in report and largest(t.read_png_rgb(out)[2], want) <= 4,
                str(report)[:300])
    upright = t.read_png_rgb(out)[2]
    for orientation in range(1, 9):
        src = with_orientation(path("yuvj444p.jpg"), path("turned.jpg"), orientation)
        report = frame(src, out)
        t.check(f"jpeg with orientation {orientation} is upright", "error" not in report
                and t.read_png_rgb(out)[:3] == turned(upright, 70, 50, orientation), str(report)[:300])

    # Two samples of colour lie above each other after the turn, where they were side by side.
    src = with_orientation(path("yuvj422p.jpg"), path("turned.jpg"), 6)
    report = frame(src, jpg)
    fmt = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=pix_fmt", "-of", "csv=p=0", jpg], capture_output=True, text=True).stdout.strip()
    t.check("the subsampling of a turned jpeg is turned", (report.get("width"), report.get("height"), fmt) == (50, 70, "yuvj440p"), f"{fmt} {report}"[:300])

    # Motion JPEG leaves out the tables that all its pictures have in common (ITU-T T.81, K.3).
    usual = path("usual.mov")
    ffmpeg(*source, "-c:v", "mjpeg", "-huffman", "default", "-pix_fmt", "yuvj420p", usual)
    want = frame(usual, out) and t.read_png_rgb(out)[2]
    data = open(usual, "rb").read()
    # The marker of the tables becomes that of an application, which nobody reads.
    without = data.replace(b"\xff\xc4", b"\xff\xe9")
    open(usual, "wb").write(without)
    report = frame(usual, out)
    t.check("jpeg without tables", without != data and "error" not in report and t.read_png_rgb(out)[2] == want, str(report)[:300])

    # A matrix of zeros leaves nothing of the pictures, and is taken for none.
    data = bytearray(open(usual, "rb").read())
    at = data.index(b"tkhd") + 44
    data[at:at + 36] = bytes(36)
    open(usual, "wb").write(data)
    report = frame(usual, out)
    t.check("a matrix of zeros", (report.get("width"), report.get("height")) == (70, 50) and t.read_png_rgb(out)[2] == want, str(report)[:300])

    # ---- movies of single pictures --------------------------------------
    for name, more, fmt in (("mjpeg.mov", ["-c:v", "mjpeg", "-q:v", "2"], "yuvj444p"), ("mjpeg.mp4", ["-c:v", "mjpeg", "-q:v", "2"], "yuvj444p"),
                            ("mjpeg.mkv", ["-c:v", "mjpeg", "-q:v", "2"], "yuvj444p"), ("png.mov", ["-c:v", "png"], "rgb24"),
                            ("png.mp4", ["-c:v", "png"], "rgb24"), ("png.mkv", ["-c:v", "png"], "rgb24")):
        src = path("single-" + name)
        ffmpeg(*source, *more, "-pix_fmt", fmt, src)
        report = frame(src, out, "--time", "0.3")
        want = planes(src, 3, fmt)
        if fmt != "rgb24":
            want = jpeg_rgb(want, 70, 50, 1, 1)
        t.check(f"{name}: picture 3", report.get("sample_index") == 3 and report.get("end_time") == 0.4
                and largest(t.read_png_rgb(out)[2], want) <= (0 if fmt == "rgb24" else 4), str(report)[:300])
    # Matroska has no name of its own for PNG, so that the writer has to choose the one of others.
    remux = os.path.join(os.path.dirname(t.BIN), "remux" + os.path.splitext(t.BIN)[1])
    moved = path("moved.mkv")
    subprocess.run([remux, path("single-png.mov"), "--output", moved], check=True, capture_output=True)
    names = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_name", "-of", "csv=p=0", moved], capture_output=True, text=True).stdout.strip()
    frame(moved, out, "--time", "0.3")
    t.check("png in matroska", names == "png" and t.read_png_rgb(out)[2] == planes(path("single-png.mov"), 3, "rgb24")
            and planes(moved, 3, "rgb24") == t.read_png_rgb(out)[2], names)
    clear_movie = path("clear.mov")
    ffmpeg(*source, "-vf", "format=rgba,colorchannelmixer=aa=0.5", "-c:v", "png", clear_movie)
    report = frame(clear_movie, out)
    got = t.read_png(out) if "error" not in report else None
    t.check("a transparent movie stays transparent", got and got[2] == 4 and got[3] == planes(clear_movie, 0, "rgba"), str(report)[:300])

    # ---- JPEG output: read by ffmpeg --------------------------------------
    movie = path("single-mjpeg.mov")
    frame(movie, out)
    want, sizes = t.read_png_rgb(out)[2], []
    for quality, error in ((100, 6), (90, 40), (50, 120)):
        report = frame(movie, jpg, "--quality", str(quality))
        back = planes(jpg)
        rgb = jpeg_rgb(back, 70, 50, 1, 1)
        t.check(f"jpeg output of quality {quality}", report.get("output_format") == "jpeg" and len(back) == 70 * 50 * 3
                and largest(rgb, want) <= error, f"{largest(rgb, want)} {report}"[:300])
        sizes.append(os.path.getsize(jpg))
    t.check("a lower quality gives a smaller file", sizes == sorted(sizes, reverse=True), str(sizes))
    frame(movie, jpg)
    t.check("the quality is 90 unless stated", os.path.getsize(jpg) == sizes[1])
    halved = path("halved.mp4")
    ffmpeg(*source, "-c:v", "libx264", "-pix_fmt", "yuv420p", halved)
    frame(halved, jpg)
    probe = t.run(["ffprobe", "-v", "error", "-show_entries", "stream=pix_fmt,width,height", "-of", "csv=p=0", jpg]).stdout.strip()
    t.check("jpeg output keeps the subsampling", probe == "70,50,yuvj420p", probe)

    # ---- movies that are shown turned --------------------------------------
    frame(halved, out)
    stored = t.read_png_rgb(out)[2]
    # ffmpeg's angle is counterclockwise, that of the report clockwise.
    for angle, orientation in ((90, 8), (180, 3), (270, 6)):
        src = path("turned.mp4")
        ffmpeg("-display_rotation", str(angle), "-i", halved, "-c", "copy", src)
        report = frame(src, out)
        t.check(f"a movie turned by {angle} degrees is upright", t.read_png_rgb(out)[:3] == turned(stored, 70, 50, orientation)
                and report["rotation"] == 360 - angle and not report["mirrored"], str(report)[:300])
    wide = path("wide.mp4")
    ffmpeg("-i", halved, "-c", "copy", "-aspect", "28:10", wide)
    report = frame(wide, out)
    t.check("pixels that are not square are named", (report.get("width"), report.get("height")) == (70, 50)
            and (report.get("display_width"), report.get("display_height")) == (140, 50), str(report)[:300])

    # ---- refusals ------------------------------------------------------------
    err = path("o_image_err.png")
    t.expect_error("jpeg of a transparent picture", [clear_movie, "--output", err[:-3] + "jpg"], "unsupported_format", "unsupported_output", err[:-3] + "jpg")
    for name, transfer in (("PQ", 16), ("HLG", 18)):
        png(path("hdr.png"), W, H, 8, 2, rows, chunk(b"cICP", bytes([9, transfer, 0, 1])))
        t.expect_error(f"a picture in {name}", [path("hdr.png"), "--output", err], "unsupported_format", "unsupported_format", err)
    t.expect_error("quality of a png", [movie, "--quality", "50", "--output", err], "invalid_argument", "invalid_range", err)
    t.expect_error("another format", [movie, "--output", err[:-3] + "gif"], "unsupported_format", "unsupported_output", err[:-3] + "gif")
    for quality in ("0", "101", "x", ""):
        t.expect_usage(f"quality {quality!r}", [movie, "--quality", quality, "--output", jpg])
    whole = open(path("yuvj420p.jpg"), "rb").read()
    open(path("cut.jpg"), "wb").write(whole[:len(whole) // 2])
    r = t.run([t.BIN, path("cut.jpg"), "--output", err])
    t.check("a jpeg that is cut off is refused", r.returncode == 1 and json.loads(r.stderr)["error"]["category"] == "corrupt_file"
            and not os.path.exists(err), r.stderr)
