#!/usr/bin/env python3
"""Frame v1 acceptance tests. Run from anywhere; paths are absolute.

Generates H.264 MP4 fixtures with ffmpeg/libx264, extracts pictures
with the `frame` binary, and verifies:
  * the decoded YUV (recovered by applying the inverse of the spec's
    colour conversion is NOT used -- instead the PNG's RGB must equal
    the section-6 integer conversion, implemented here in Python, of
    ffmpeg's own decode of the same sample) -- the pixel pass criterion
    is exact equality, per spec section 11;
  * PNG byte structure (signature, IHDR/IDAT/IEND only), unpacked here;
  * single pictures, movies of JPEG and PNG pictures, JPEG output, and
    pictures that are shown turned (images.py);
  * report fields in JSON / XML / CSV forms;
  * which picture belongs to a time, for movies whose pictures appear at
    times that follow from how the file was made (spec section 4);
  * usage errors (exit 2) and structured processing errors (exit 1).
"""
import json
import os
import resource
import signal
import struct
import subprocess
import sys
import tempfile
import zlib
from fractions import Fraction

import images

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BIN = os.path.join(ROOT, "target/release/frame")
USAGE = ("frame [--format json|xml|csv] [--time <seconds>] "
         "[--track <n>] [--quality 1-100] [--overwrite] <input> --output <path>")
FAILURES = []


def run(cmd, timeout=600, before=None):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout,
                          preexec_fn=before)


def full_disk():
    """Let a program fail like on a full disk: no file can grow beyond 200
    bytes. Runs in the child, in front of the program."""
    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
    resource.setrlimit(resource.RLIMIT_FSIZE, (200, 200))


def check(name, cond, detail=""):
    status = "OK " if cond else "FAIL"
    print(f"[{status}] {name} {detail}")
    if not cond:
        FAILURES.append(name)


# ----------------------------------------------------------------------
# PNG reading (independent of the implementation under test)
# ----------------------------------------------------------------------
def read_png(path):
    """The size, the number of channels, the pixels and the whole file. The
    structure is checked against section 7 of the specification."""
    data = open(path, "rb").read()
    assert data[:8] == bytes([137, 80, 78, 71, 13, 10, 26, 10]), "signature"
    pos, chunks, idat = 8, [], b""
    while pos < len(data):
        (ln,) = struct.unpack(">I", data[pos:pos + 4])
        typ = data[pos + 4:pos + 8]
        body = data[pos + 8:pos + 8 + ln]
        (crc,) = struct.unpack(">I", data[pos + 8 + ln:pos + 12 + ln])
        assert zlib.crc32(typ + body) & 0xFFFFFFFF == crc, "bad CRC"
        chunks.append(typ)
        if typ == b"IDAT":
            idat += body
        pos += 12 + ln
    assert chunks[0] == b"IHDR" and chunks[-1] == b"IEND" and set(chunks[1:-1]) == {b"IDAT"}, chunks
    w, h, bd, ct, comp, filt, inter = struct.unpack(">IIBBBBB", data[16:29])
    assert (bd, comp, filt, inter) == (8, 0, 0, 0) and ct in (2, 6), "IHDR fields"
    n = 3 if ct == 2 else 4
    raw, stride = zlib.decompress(idat), w * n
    assert len(raw) == (stride + 1) * h, "raw size"
    out, above = bytearray(), bytes(stride)
    for y in range(h):
        kind, row = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        if kind == 1:
            for i in range(n, stride):
                row[i] = (row[i] + row[i - n]) & 255
        elif kind == 2:
            row = bytearray((v + u) & 255 for v, u in zip(row, above))
        elif kind == 3:
            for i in range(stride):
                row[i] = (row[i] + ((row[i - n] if i >= n else 0) + above[i]) // 2) & 255
        elif kind == 4:
            for i in range(stride):
                left, corner = (row[i - n], above[i - n]) if i >= n else (0, 0)
                up = above[i]
                by_left, by_up, by_corner = abs(up - corner), abs(left - corner), abs(left + up - 2 * corner)
                best = left if by_left <= by_up and by_left <= by_corner else up if by_up <= by_corner else corner
                row[i] = (row[i] + best) & 255
        else:
            assert kind == 0, "filter type"
        out += row
        above = row
    return w, h, n, bytes(out), data


def read_png_rgb(path):
    w, h, n, pixels, data = read_png(path)
    assert n == 3, "a picture without transparency must be RGB"
    return w, h, pixels, data


# ----------------------------------------------------------------------
# Section 6 integer colour conversion (independent Python implementation)
# ----------------------------------------------------------------------
def clip(v):
    return 0 if v < 0 else 255 if v > 255 else v


def yuv_to_rgb(yuv, w, h, matrix, full):
    ys = yuv[:w * h]
    cw, ch = (w + 1) // 2, (h + 1) // 2
    us = yuv[w * h:w * h + cw * ch]
    vs = yuv[w * h + cw * ch:w * h + 2 * cw * ch]
    out = bytearray()
    for y in range(h):
        for x in range(w):
            yv = ys[y * w + x]
            uc = us[(y >> 1) * cw + (x >> 1)] - 128
            vc = vs[(y >> 1) * cw + (x >> 1)] - 128
            if not full:
                y16 = yv - 16
                if matrix == 601:
                    r = (298 * y16 + 409 * vc + 128) >> 8
                    g = (298 * y16 - 100 * uc - 208 * vc + 128) >> 8
                    b = (298 * y16 + 516 * uc + 128) >> 8
                else:
                    r = (298 * y16 + 459 * vc + 128) >> 8
                    g = (298 * y16 - 55 * uc - 136 * vc + 128) >> 8
                    b = (298 * y16 + 541 * uc + 128) >> 8
            else:
                if matrix == 601:
                    r = (256 * yv + 359 * vc + 128) >> 8
                    g = (256 * yv - 88 * uc - 183 * vc + 128) >> 8
                    b = (256 * yv + 454 * uc + 128) >> 8
                else:
                    r = (256 * yv + 403 * vc + 128) >> 8
                    g = (256 * yv - 48 * uc - 120 * vc + 128) >> 8
                    b = (256 * yv + 475 * uc + 128) >> 8
            out += bytes((clip(r), clip(g), clip(b)))
    return bytes(out)


def ffmpeg_yuv(path, sample_idx, w, h):
    """Decode one sample (decode order == display order: fixtures use
    no B-frames) with ffmpeg and return its yuv420p bytes."""
    out = subprocess.run(
        ["ffmpeg", "-y", "-v", "error", "-i", path,
         "-vf", f"select='eq(n\\,{sample_idx})'", "-frames:v", "1",
         "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"],
        capture_output=True)
    assert out.returncode == 0
    expect = w * h * 3 // 2
    assert len(out.stdout) == expect, (len(out.stdout), expect)
    return out.stdout


# ----------------------------------------------------------------------
# Fixture generation
# ----------------------------------------------------------------------
def gen(tmp, name, lavfi, profile, extra, frames=1):
    dst = os.path.join(tmp, name + ".mp4")
    cmd = ["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", lavfi,
           "-frames:v", str(frames), "-c:v", "libx264",
           "-profile:v", profile, "-pix_fmt", "yuv420p",
           "-bf", "0"] + extra + [dst]
    r = run(cmd)
    assert r.returncode == 0, (name, r.stderr)
    return dst


def extract(name, src, out, args=()):
    r = run([BIN] + list(args) + [src, "--output", out])
    return r


def expect_pixels(name, src, out, w, h, matrix, full, sample_idx, args=()):
    if os.path.exists(out):
        os.remove(out)
    r = extract(name, src, out, args)
    check(f"{name}: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return None
    check(f"{name}: stderr empty", r.stderr == "")
    rep = json.loads(r.stdout)["frame"]
    # track_index is the index into probe's streams array (spec section
    # 8), so the first stream of a video-only file reports 0.
    check(f"{name}: report fields",
          rep["codec_name"] == "h264"
          and rep["backend_id"] == "omva-cpu-h264"
          and rep["track_index"] == 0
          and rep["width"] == w and rep["height"] == h
          and rep["sample_index"] == sample_idx
          and rep["output_size"] == os.path.getsize(out),
          json.dumps(rep))
    pw, ph, rgb, _ = read_png_rgb(out)
    check(f"{name}: png dims", (pw, ph) == (w, h))
    ref = yuv_to_rgb(ffmpeg_yuv(src, sample_idx, w, h), w, h, matrix, full)
    ndiff = sum(1 for a, b in zip(rgb, ref) if a != b)
    check(f"{name}: RGB exact vs ffmpeg YUV + spec conversion",
          rgb == ref, f"ndiff={ndiff}/{len(ref)}")
    return rep


# ----------------------------------------------------------------------
# What a movie shows (spec section 4)
# ----------------------------------------------------------------------
def decode_all(path, w, h):
    """All pictures of a file as ffmpeg decodes them, in presentation order."""
    r = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-fps_mode",
                        "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p",
                        "-"], capture_output=True)
    size = w * h * 3 // 2
    assert r.returncode == 0 and len(r.stdout) % size == 0, r.stderr
    return [r.stdout[i:i + size] for i in range(0, len(r.stdout), size)]


def presentation_order(path):
    """The numbers of the samples, in the order in which they are shown."""
    r = run(["ffprobe", "-v", "error", "-select_streams", "v:0",
             "-show_entries", "packet=pts", "-of", "csv=p=0", path])
    times = [int(line.strip(",")) for line in r.stdout.split()]
    return sorted(range(len(times)), key=lambda i: times[i])


def box_at(data, typ, start=0):
    """The position and the size of the first box `typ` behind `start`."""
    at = data.index(typ, start) - 4
    return at, struct.unpack_from(">I", data, at)[0]


def with_edits(src, dst, edits):
    """Give the only track of `src` the edit list `edits`: (duration in units
    of the movie, media time, speed). The samples lie in front of moov, so
    that their positions stay."""
    data = open(src, "rb").read()
    assert data.index(b"mdat") < data.index(b"moov")
    table = b"".join(struct.pack(">Iihh", d, m, speed, 0) for d, m, speed in edits)
    elst = struct.pack(">I4sII", 16 + len(table), b"elst", 0, len(edits)) + table
    edts = struct.pack(">I4s", 8 + len(elst), b"edts") + elst
    old, size = box_at(data, b"edts")
    moov, trak = box_at(data, b"moov")[0], box_at(data, b"trak")[0]
    data = bytearray(data[:old] + edts + data[old + size:])
    for at in (moov, trak):
        length = struct.unpack_from(">I", data, at)[0]
        struct.pack_into(">I", data, at, length + len(edts) - size)
    open(dst, "wb").write(bytes(data))
    return dst


def six(value):
    """A time as the reports state it."""
    micros = (abs(value) * 2_000_000 + 1) // 2
    return f"{micros // 1_000_000}.{micros % 1_000_000:06d}"


def expect_shown(name, src, out, shows, order, pictures, size, pixels=True):
    """`shows` lists when the movie shows which picture: (from, until, number
    in presentation order). Ask for times in front of, at, between and behind
    all of them."""
    half = Fraction(1, 2_000_000)
    times = {Fraction(0), shows[-1][1] + 5}
    for start, end, _ in shows:
        times |= {start, start + Fraction(1, 1_000_000), (start + end) / 2,
                  end - Fraction(1, 1_000_000), end}
    wrong, seen = [], {}
    for t in sorted(times):
        t = Fraction(six(t))
        appeared = [s for s in shows if s[0] <= t + half]
        start, end, number = max(appeared, key=lambda s: s[0]) if appeared else shows[0]
        r = extract(name, src, out, ("--time", six(t), "--format", "csv", "--overwrite"))
        expected = [six(t), six(start), str(order[number])]
        fields = next((line for line in r.stdout.split("\n") if line.startswith("frame,")), "," * 10).split(",")
        if r.returncode or fields[4:7] != expected or fields[10] != six(end):
            wrong.append((six(t), expected + [six(end)], r.stdout.strip() or r.stderr.strip()))
        elif pixels and number not in seen:
            seen[number] = read_png_rgb(out)[2] == yuv_to_rgb(pictures[number], *size, 601, False)
    check(f"{name}: the picture on the screen at {len(times)} times", not wrong, str(wrong[:2]) if wrong else "")
    if pixels:
        differ = [n for n, same in seen.items() if not same]
        check(f"{name}: RGB exact for {len(seen)} pictures", not differ, str(differ[:9]) if differ else "")


def shown_from(times, begin, end, movie=0):
    """What a part of the media from `begin` to `end` shows if it begins at
    `movie`. `times` states when the pictures appear in the media, with the end
    of the last one as the last."""
    shows = []
    for number, (a, b) in enumerate(zip(times, times[1:])):
        a, b = max(a, begin), min(b, end)
        if a < b:
            shows.append((movie + a - begin, movie + b - begin, number))
    return shows


def test_what_the_movie_shows(tmp):
    size = (64, 48)
    out = os.path.join(tmp, "o_shown.png")
    colour = ["-colorspace", "smpte170m", "-pix_fmt", "yuv420p"]

    def encode(name, params, frames, *more, rate=10):
        dst = os.path.join(tmp, name + ".mp4")
        source = f"testsrc2=size={size[0]}x{size[1]}:rate={rate}"
        r = run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", source, "-frames:v", str(frames), *more,
                 "-c:v", "libx264", "-x264-params", params, *colour, dst])
        assert r.returncode == 0, (name, r.stderr)
        return dst

    def copy(name, before, src, *after):
        dst = os.path.join(tmp, name)
        r = run(["ffmpeg", "-y", "-v", "error", *before, "-i", src, "-c", "copy", *after, dst])
        assert r.returncode == 0, (name, r.stderr)
        return dst

    tenth = Fraction(1, 10)
    b = encode("b", "keyint=20:min-keyint=20:bframes=3:b-adapt=0:b-pyramid=normal:scenecut=0", 45)
    pictures, order = decode_all(b, *size), presentation_order(b)
    check("fixture b: samples are not in presentation order", order != sorted(order) and len(pictures) == 45)
    check("fixture b: no two pictures are the same", len(set(pictures)) == 45)
    times = [n * tenth for n in range(46)]
    whole = shown_from(times, 0, times[-1])
    expect_shown("b", b, out, whole, order, pictures, size)

    # Unequal durations: a gap behind every third picture.
    uneven = encode("uneven", "keyint=20:bframes=2:b-adapt=0", 20, "-vf", "setpts=(N+floor(N/3))/(10*TB)",
                    "-fps_mode", "passthrough")
    steps = [(n + n // 3) * tenth for n in range(20)]
    expect_shown("uneven", uneven, out, shown_from(steps + [steps[-1] + tenth], 0, 99),
                 presentation_order(uneven), decode_all(uneven, *size), size)

    # Times that have no end in decimal digits.
    ntsc = encode("ntsc", "keyint=20:bframes=2:b-adapt=0", 20, rate="30000/1001")
    expect_shown("ntsc", ntsc, out, shown_from([Fraction(n * 1001, 30000) for n in range(21)], 0, 99),
                 presentation_order(ntsc), decode_all(ntsc, *size), size, pixels=False)

    # The movie begins between the key frames, whose pictures it hides.
    hidden = copy("hidden.mp4", ["-ss", "2.55"], b)
    late = Fraction("2.55")
    expect_shown("hidden", hidden, out, shown_from(times, late, 99), [i - 20 for i in order], pictures, size)

    # It begins later than the sound would.
    delayed = copy("delayed.mp4", ["-itsoffset", "0.5"], b)
    expect_shown("delayed", delayed, out, shown_from(times, 0, 99, movie=5 * tenth), order, pictures, size)

    # A pause in front, a part, a pause, a part from before, and the first
    # part once more. The offset of the first picture is that of the encoder.
    scale = struct.unpack_from(">I", open(b, "rb").read(), box_at(open(b, "rb").read(), b"mdhd")[0] + 20)[0]
    first = struct.unpack_from(">i", open(b, "rb").read(), box_at(open(b, "rb").read(), b"elst")[0] + 20)[0]

    def media(t):
        return first + int(t * scale)

    parts = with_edits(b, os.path.join(tmp, "parts.mp4"), [
        (250, -1, 1), (1000, media(Fraction("2.15")), 1), (500, -1, 1), (730, media(0), 1),
        (1000, media(Fraction("2.15")), 1)])
    shows = (shown_from(times, Fraction("2.15"), Fraction("3.15"), Fraction("0.25"))
             + shown_from(times, 0, Fraction("0.73"), Fraction("1.75"))
             + shown_from(times, Fraction("2.15"), Fraction("3.15"), Fraction("2.48")))
    expect_shown("parts", parts, out, shows, order, pictures, size)

    # The same movie in fragments.
    fragments = copy("fragments.mp4", [], b, "-movflags", "frag_keyframe+delay_moov+default_base_moof")
    expect_shown("fragments", fragments, out, whole, order, pictures, size, pixels=False)
    same = []
    for src in (b, fragments):
        r = extract("fragments", src, out, ("--time", "3.33", "--overwrite"))
        same.append((r.stdout, open(out, "rb").read()))
    check("fragments: the PNG and the report of the original", same[0] == same[1])

    # I pictures at which a decoder cannot start are marked as sync samples.
    group = encode("open", "keyint=10:min-keyint=10:open-gop=1:bframes=3:b-adapt=0:scenecut=0", 35)
    group_order = presentation_order(group)
    group_times = [n * tenth for n in range(36)]
    expect_shown("open-gop", group, out, shown_from(group_times, 0, 99), group_order, decode_all(group, *size), size)
    # Without the only IDR picture nothing can be decoded.
    headless = copy("headless.mp4", ["-ss", "1.5"], group)
    expect_error("no-idr", [headless, "--time", "1", "--output", out + ".err"],
                 "unsupported_format", "non_idr_start_not_supported", out + ".err")

    # Two recordings that ffmpeg joins: there is one configuration record, and
    # the samples have the parameter sets of the second one.
    other = encode("other", "keyint=10:min-keyint=10:cabac=0:bframes=0:scenecut=0:chroma-qp-offset=6:ref=1", 25)
    names = os.path.join(tmp, "names.txt")
    with open(names, "w") as f:
        f.writelines(f"file '{path}'\n" for path in (b, other))
    joined = copy("joined.mp4", ["-f", "concat", "-safe", "0"], names)
    expect_shown("joined", joined, out, shown_from([n * tenth for n in range(71)], 0, 99),
                 order + list(range(45, 70)), pictures + decode_all(other, *size), size)

    # The second of two video tracks.
    two = os.path.join(tmp, "two.mp4")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", uneven, "-f", "lavfi", "-i", "sine=duration=2", "-i", b,
             "-map", "0", "-map", "1", "-map", "2", "-c:v", "copy", "-c:a", "aac", two])
    assert r.returncode == 0, r.stderr
    r = extract("track 2", two, out, ("--track", "2", "--time", "0.75", "--overwrite"))
    report = json.loads(r.stdout)["frame"] if r.returncode == 0 else {}
    check("track 2: report", report.get("track_index") == 2 and report.get("actual_time") == 0.7, r.stdout + r.stderr)
    check("track 2: RGB exact", read_png_rgb(out)[2] == yuv_to_rgb(pictures[7], *size, 601, False))

    for name, edits, code in [("nothing-shown", [(1000, -1, 1)], "no_samples"),
                              ("speed", [(500, first, 1), (500, first, 2)], "unsupported_edit_list")]:
        edited = with_edits(b, os.path.join(tmp, name + ".mp4"), edits)
        expect_error(name, [edited, "--output", out + ".err"], "unsupported_format", code, out + ".err")
    for name, more in [("wav", ["-c:a", "pcm_s16le"]), ("mp3", []), ("avi", ["-c:a", "pcm_s16le"])]:
        path = os.path.join(tmp, "sound." + name)
        r = run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", "sine=duration=1", *more, path])
        assert r.returncode == 0, r.stderr
        expect_error(name, [path, "--output", out + ".err"], "unsupported_format", "unsupported_format", out + ".err")


def expect_error(name, args, category, code, out_path=None):
    if out_path and os.path.exists(out_path):
        os.remove(out_path)
    r = run([BIN] + args)
    ok = r.returncode == 1 and r.stdout == ""
    detail = r.stderr.strip()[:160]
    if ok:
        try:
            err = json.loads(r.stderr)
            ok = (err["error"]["category"] == category
                  and err["error"]["code"] == code)
            detail = f"{category}/{code}"
        except Exception:
            ok = False
    check(f"error {name}", ok, detail)
    if out_path:
        check(f"error {name}: no output left", not os.path.exists(out_path))


def expect_usage(name, args):
    r = run([BIN] + args)
    ok = (r.returncode == 2 and r.stdout == ""
          and json.loads(r.stderr)["error"]["details"]["usage"] == USAGE)
    check(f"usage {name}", ok,
          f"rc={r.returncode} stderr={r.stderr.strip()[:120]!r}")


def main():
    r = run(["ffmpeg", "-hide_banner", "-encoders"])
    check("libx264 available", "libx264" in r.stdout)
    check("frame binary exists", os.path.isfile(BIN))

    tmp = tempfile.mkdtemp(prefix="frame-tests-")

    # ---- pixel-exact fixtures, one per profile/entropy combination --
    base = gen(tmp, "base_cavlc", "testsrc2=size=320x180:rate=10",
               "baseline", ["-x264opts", "cabac=0", "-g", "10",
                            "-colorspace", "smpte170m"], frames=20)
    expect_pixels("baseline-cavlc-320x180", base,
                  os.path.join(tmp, "o_base.png"), 320, 180, 601, False, 0)

    main_cavlc = gen(tmp, "main_cavlc", "smptebars=size=640x360:rate=10",
                     "main", ["-x264opts", "cabac=0",
                              "-colorspace", "smpte170m"], frames=1)
    expect_pixels("main-cavlc-640x360", main_cavlc,
                  os.path.join(tmp, "o_main_cavlc.png"), 640, 360,
                  601, False, 0)

    main_cabac = gen(tmp, "main_cabac", "testsrc2=size=320x240:rate=10",
                     "main", ["-colorspace", "smpte170m"], frames=1)
    expect_pixels("main-cabac-320x240", main_cabac,
                  os.path.join(tmp, "o_main_cabac.png"), 320, 240,
                  601, False, 0)

    high854 = gen(tmp, "high_854", "testsrc2=size=854x480:rate=10",
                  "high", ["-colorspace", "bt709"], frames=1)
    expect_pixels("high-cabac-854x480", high854,
                  os.path.join(tmp, "o_854.png"), 854, 480, 709, False, 0)

    high1080 = gen(tmp, "high_1080", "testsrc2=size=1920x1080:rate=10",
                   "high", ["-colorspace", "bt709"], frames=1)
    expect_pixels("high-cabac-1920x1080", high1080,
                  os.path.join(tmp, "o_1080.png"), 1920, 1080,
                  709, False, 0)

    high_cavlc = gen(tmp, "high_cavlc", "testsrc2=size=640x360:rate=10",
                     "high", ["-x264opts", "cabac=0",
                              "-colorspace", "bt709"], frames=1)
    expect_pixels("high-cavlc-640x360", high_cavlc,
                  os.path.join(tmp, "o_high_cavlc.png"), 640, 360,
                  709, False, 0)

    full_range = gen(tmp, "full_range", "testsrc2=size=176x144:rate=10",
                     "high", ["-color_range", "pc",
                              "-colorspace", "bt709"], frames=1)
    expect_pixels("high-cabac-fullrange", full_range,
                  os.path.join(tmp, "o_full.png"), 176, 144, 709, True, 0)

    # ---- selection on the 2-GOP baseline fixture --------------------
    # 20 pictures, one every 0.1 s, with IDR pictures at 0.0 and 1.0
    sel_out = os.path.join(tmp, "o_sel.png")
    rep = expect_pixels("select-time-1.0", base, sel_out, 320, 180,
                        601, False, 10, args=("--time", "1"))
    if rep:
        check("select-time-1.0: times",
              rep["requested_time"] == 1.0 and rep["actual_time"] == 1.0
              and rep["end_time"] == 1.1, json.dumps(rep))
    rep = expect_pixels("select-time-0.5", base, sel_out, 320, 180,
                        601, False, 5,
                        args=("--time", "0.5", "--overwrite"))
    if rep:
        check("select-time-0.5: times",
              rep["requested_time"] == 0.5 and rep["actual_time"] == 0.5,
              json.dumps(rep))
    rep = expect_pixels("select-time-99", base, sel_out, 320, 180,
                        601, False, 19,
                        args=("--time", "99", "--overwrite"))
    if rep:
        check("select-time-99: the last picture, which is gone by then",
              rep["actual_time"] == 1.9 and rep["end_time"] == 2.0, json.dumps(rep))
    rep = expect_pixels("select-time-0.999999", base, sel_out, 320, 180,
                        601, False, 9,
                        args=("--time=0.999999", "--overwrite"))
    if rep:
        check("select-time-0.999999: actual 0.9",
              rep["actual_time"] == 0.9, json.dumps(rep))

    # ---- what a movie shows when -------------------------------------
    test_what_the_movie_shows(tmp)

    # ---- single pictures, JPEG and PNG, turned pictures -----------------
    images.test(sys.modules[__name__], tmp)

    # ---- determinism --------------------------------------------------
    d1 = os.path.join(tmp, "o_det1.png")
    d2 = os.path.join(tmp, "o_det2.png")
    extract("det", base, d1)
    extract("det", base, d2)
    check("deterministic PNG bytes",
          open(d1, "rb").read() == open(d2, "rb").read())

    # ---- report formats ----------------------------------------------
    xout = os.path.join(tmp, "o_fmt.png")
    r = extract("xml", base, xout, ("--format", "xml"))
    check("xml report", r.returncode == 0
          and r.stdout.startswith('<?xml version="1.0" encoding="UTF-8"?>')
          and '<frame track_index="0" codec_name="h264"' in r.stdout
          and 'sample_index="0"' in r.stdout, r.stdout[:160])
    r = extract("csv", base, xout, ("--format=csv", "--overwrite"))
    size = os.path.getsize(xout)
    rows = r.stdout.split("\n")
    check("csv report", r.returncode == 0 and rows[0].startswith("omva,frame,") and rows[1:] ==
          [f"frame,0,h264,omva-cpu-h264,0.000000,0.000000,0,320,180,{size},0.100000,false,png,0,false,320,180,false,", "check,picture_composition_time,0,0,true",
           f"check,output_size,{size},{size},true", "check,output_rows,180,180,true", "verified,true", ""],
          r.stdout[:400])
    r = extract("json", base, xout, ("--overwrite",))
    check("json report ends with one line feed", r.stdout.endswith("  ]\n}\n"), repr(r.stdout[-20:]))

    # ---- usage errors (exit 2) ----------------------------------------
    expect_usage("no-args", [])
    expect_usage("missing-output", [base])
    expect_usage("unknown-option", [base, "--bogus", "1", "--output", xout])
    expect_usage("bad-format", [base, "--format", "yaml", "--output", xout])
    expect_usage("two-inputs", [base, base, "--output", xout])
    expect_usage("bad-time", [base, "--time", "1e3", "--output", xout])

    # ---- structured processing errors (exit 1) ------------------------
    eout = os.path.join(tmp, "o_err.png")
    expect_error("file-not-found",
                 [os.path.join(tmp, "nope.mp4"), "--output", eout],
                 "io_error", "file_not_found", eout)
    expect_error("negative-time",
                 [base, "--time", "-1", "--output", eout],
                 "invalid_argument", "invalid_range", eout)
    expect_error("track-out-of-range",
                 [base, "--track", "2", "--output", eout],
                 "invalid_argument", "track_out_of_range", eout)

    # output exists / overwrite
    exists_out = os.path.join(tmp, "o_exists.png")
    extract("seed", base, exists_out)
    expect_error("output-exists", [base, "--output", exists_out],
                 "io_error", "output_exists")
    check("output-exists: pre-existing file kept",
          os.path.exists(exists_out))
    r = extract("overwrite", base, exists_out, ("--overwrite",))
    check("overwrite succeeds", r.returncode == 0, r.stderr.strip()[:120])

    # output is input
    expect_error("output-is-input", [base, "--output", base],
                 "io_error", "output_is_input")

    # audio-only file: no video track
    audio_only = os.path.join(tmp, "audio.m4a")
    run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi",
         "-i", "sine=frequency=440:duration=1", "-c:a", "aac", audio_only])
    expect_error("no-video-track", [audio_only, "--output", eout],
                 "unsupported_format", "no_video_track", eout)

    # stss rewritten to point at a non-IDR sample (sample 2, a P-frame): the
    # start follows from the content of the samples, not from this table.
    crafted = os.path.join(tmp, "crafted.mp4")
    data = bytearray(open(base, "rb").read())
    pos = data.find(b"stss")
    assert pos > 0
    entry_count_off = pos + 8
    first_entry_off = entry_count_off + 4
    struct.pack_into(">I", data, entry_count_off, 1)
    struct.pack_into(">I", data, first_entry_off, 2)
    open(crafted, "wb").write(bytes(data))
    answers = []
    for src in (base, crafted):
        r = extract("stss-non-idr", src, sel_out, ("--time", "1.5", "--overwrite"))
        answers.append((r.returncode, r.stdout, open(sel_out, "rb").read()))
    check("stss-non-idr: the same picture", answers[0][0] == 0 and answers[0] == answers[1], answers[1][1])

    # ---- temp-file write path (spec 0.2 sections 2.4 / 9) -------------
    # A successful run renames the temp file onto the output path, so it may
    # not remain afterwards. A file of the user with a similar name stays.
    part_out = os.path.join(tmp, "o_part.png")
    with open(part_out + ".part", "wb") as f:
        f.write(b"MINE")
    r = extract("part", base, part_out)
    parts = [n for n in os.listdir(tmp) if n.endswith(".part")]
    check("temp-write: success leaves no .part",
          r.returncode == 0 and parts == ["o_part.png.part"], parts)
    check("temp-write: a file of the user stays",
          open(part_out + ".part", "rb").read() == b"MINE")
    os.remove(part_out + ".part")

    # Write failure with a pre-existing output, in the middle of the temp
    # file. The run must report io_error/write_failed (registry D3) and the
    # pre-existing output must
    # keep its original bytes even with --overwrite. (A genuine
    # exit-verification failure cannot be induced from outside this way:
    # the PNG is verified against the very pixels it was generated from,
    # so the write-failure route is used to exercise the same guarantee --
    # on any failure before the rename, the output path is untouched.)
    wf_out = os.path.join(tmp, "o_writefail.png")
    with open(wf_out, "wb") as f:
        f.write(b"PRE-EXISTING")
    r = run([BIN, "--overwrite", base, "--output", wf_out], before=full_disk)
    ok = r.returncode == 1 and r.stdout == ""
    if ok:
        try:
            err = json.loads(r.stderr)
            ok = (err["error"]["category"] == "io_error"
                  and err["error"]["code"] == "write_failed")
        except Exception:
            ok = False
    check("error write-failed", ok,
          r.stderr.strip()[:160])
    check("write-failed: pre-existing output kept",
          open(wf_out, "rb").read() == b"PRE-EXISTING")
    check("write-failed: no .part left",
          not [n for n in os.listdir(tmp) if n.endswith(".part")])

    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        sys.exit(1)
    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
