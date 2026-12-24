#!/usr/bin/env python3
"""Frame v1 acceptance tests. Run from anywhere; paths are absolute.

Generates H.264 MP4 fixtures with ffmpeg/libx264, extracts keyframes
with the `frame` binary, and verifies:
  * the decoded YUV (recovered by applying the inverse of the spec's
    colour conversion is NOT used -- instead the PNG's RGB must equal
    the section-6 integer conversion, implemented here in Python, of
    ffmpeg's own decode of the same sample) -- the pixel pass criterion
    is exact equality, per spec section 11;
  * PNG byte structure (signature, IHDR/IDAT/IEND only, stored DEFLATE);
  * report fields in JSON / XML / CSV forms;
  * keyframe selection and clamping rules;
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

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
BIN = os.path.join(ROOT, "target/release/frame")
USAGE = ("Usage: frame [--format json|xml|csv] [--time <seconds>] "
         "[--track <n>] [--overwrite] <input> --output <path>")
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
def read_png_rgb(path):
    data = open(path, "rb").read()
    assert data[:8] == b"\x89PNG\r\n\x1a\n", "bad signature"
    pos = 8
    chunks = []
    idat = b""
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
    assert chunks == [b"IHDR", b"IDAT", b"IEND"], chunks
    w, h, bd, ct, comp, filt, inter = struct.unpack(">IIBBBBB", chunks and open(path, "rb").read()[16:29])
    assert (bd, ct, comp, filt, inter) == (8, 2, 0, 0, 0), "IHDR fields"
    assert idat[:2] == b"\x78\x01", "zlib header must be 78 01"
    raw = zlib.decompress(idat)
    stride = 1 + w * 3
    assert len(raw) == stride * h, "raw size"
    rgb = bytearray()
    for y in range(h):
        row = raw[y * stride:(y + 1) * stride]
        assert row[0] == 0, "filter byte must be 0"
        rgb += row[1:]
    return w, h, bytes(rgb), data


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
          and r.stderr.strip() == USAGE)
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

    # ---- keyframe selection on the 2-GOP baseline fixture -----------
    # keyframes at sample 0 (t=0.0) and sample 10 (t=1.0)
    sel_out = os.path.join(tmp, "o_sel.png")
    rep = expect_pixels("select-time-1.0", base, sel_out, 320, 180,
                        601, False, 10, args=("--time", "1"))
    if rep:
        check("select-time-1.0: times",
              rep["requested_time"] == 1.0 and rep["actual_time"] == 1.0,
              json.dumps(rep))
    rep = expect_pixels("select-time-0.5", base, sel_out, 320, 180,
                        601, False, 0,
                        args=("--time", "0.5", "--overwrite"))
    if rep:
        check("select-time-0.5: times",
              rep["requested_time"] == 0.5 and rep["actual_time"] == 0.0,
              json.dumps(rep))
    rep = expect_pixels("select-time-99-clamp", base, sel_out, 320, 180,
                        601, False, 10,
                        args=("--time", "99", "--overwrite"))
    if rep:
        check("select-time-99: actual is last keyframe",
              rep["actual_time"] == 1.0, json.dumps(rep))
    rep = expect_pixels("select-time-0.999999", base, sel_out, 320, 180,
                        601, False, 0,
                        args=("--time=0.999999", "--overwrite"))
    if rep:
        check("select-time-0.999999: actual 0",
              rep["actual_time"] == 0.0, json.dumps(rep))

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
    fields = [f.strip() for f in r.stdout.strip().split(",")]
    # The spec's column list has 10 names (its text says 11 -- the
    # implementation emits the 10 listed fields, no header row).
    check("csv report (10 listed columns)", r.returncode == 0
          and len(fields) == 10 and fields[0] == "frame"
          and fields[1] == "0" and fields[2] == "h264"
          and fields[3] == "omva-cpu-h264" and fields[6] == "0"
          and fields[7] == "320" and fields[8] == "180",
          r.stdout.strip()[:160])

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

    # stss rewritten to point at a non-IDR sample (sample 2, a P-frame):
    # the request then starts at a non-IDR access unit, and the backend
    # must refuse with non_idr_start_not_supported (backend contract 0.3).
    crafted = os.path.join(tmp, "crafted.mp4")
    data = bytearray(open(base, "rb").read())
    pos = data.find(b"stss")
    assert pos > 0
    entry_count_off = pos + 8
    first_entry_off = entry_count_off + 4
    struct.pack_into(">I", data, entry_count_off, 1)
    struct.pack_into(">I", data, first_entry_off, 2)
    open(crafted, "wb").write(bytes(data))
    expect_error("stss-non-idr", [crafted, "--output", eout],
                 "unsupported_format", "non_idr_start_not_supported", eout)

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
