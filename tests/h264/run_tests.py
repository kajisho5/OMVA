#!/usr/bin/env python3
"""Exact-match tests for the in-house H.264 backend (omva-cpu-h264).

Each case encodes a short synthetic clip with ffmpeg + libx264, feeds the
whole sequence of access units to the backend in one request (through the
harness in examples/h264_bundle_decode.rs) and compares every returned
frame byte for byte with ffmpeg's own decode of the same stream.

Fixtures are generated at run time into a temporary directory and never
committed. Requirements: cargo, ffmpeg built with libx264, ffprobe.

    python3 tests/h264/run_tests.py            # all cases
    python3 tests/h264/run_tests.py -k cabac   # cases whose name contains "cabac"
    python3 tests/h264/run_tests.py --keep     # keep the work directory

Exit status: 0 all cases passed, 1 at least one case failed, 2 the test
could not run (missing tool, fixture generation failed).
"""

import argparse
import os
import shutil
import struct
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
HARNESS = os.path.join(ROOT, "target", "release", "examples", "h264_bundle_decode")


class SetupError(Exception):
    pass


def run(cmd, **kw):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kw)


def must(cmd, what):
    r = run(cmd)
    if r.returncode != 0:
        raise SetupError("%s failed: %s\n%s" % (what, " ".join(cmd), r.stderr.decode("utf-8", "replace")[-2000:]))
    return r


# --------------------------------------------------------------------------
# Clip sources (ffmpeg lavfi graphs). All content is synthetic.
# --------------------------------------------------------------------------

def src_pan(w, h):
    # A window panning over a test pattern: real motion in every frame and
    # motion vectors that reach outside the picture at the borders.
    return "testsrc2=size=640x480:rate=30,crop=%d:%d:x='mod(n*5,400)':y='mod(n*3,300)'" % (w, h)


def src_fade(w, h):
    # Brightness ramps make the encoder choose explicit weighted prediction.
    return ("testsrc2=size=640x480:rate=30,crop=%d:%d:x='mod(n*2,400)':y='mod(n,300)',"
            "fade=t=in:st=0:d=0.6,fade=t=out:st=0.9:d=0.6" % (w, h))


def src_cuts(w, h):
    # Abrupt content changes with scene-cut detection disabled force intra
    # macroblocks inside P and B pictures.
    return ("testsrc2=size=640x480:rate=30,crop=%d:%d:x='mod(n*5,400)':y='mod(n*3,300)',"
            "hue=h='90*floor(n/7)',rotate='if(lt(mod(n,14),7),0,PI)',noise=alls=12:allf=t" % (w, h))


def src_noise(w, h):
    # Strong temporal noise: incompressible content at a very low QP makes
    # the encoder fall back to I_PCM macroblocks.
    return "testsrc2=size=%dx%d:rate=30,noise=alls=100:allf=t+u" % (w, h)


# name, source, (w, h), frames, profile, x264 params
CASES = [
    ("p_cavlc_nodeblock", src_pan, (176, 144), 24, "baseline", "no-deblock=1:ref=1:partitions=all:scenecut=0"),
    ("p_cavlc", src_pan, (176, 144), 24, "baseline", "ref=1:partitions=all:scenecut=0"),
    ("p_cavlc_multiref", src_pan, (176, 144), 40, "baseline", "ref=5:partitions=all:scenecut=0:keyint=250"),
    ("p_cavlc_crop", src_pan, (182, 118), 20, "baseline", "ref=2:partitions=all:scenecut=0"),
    ("p_cavlc_slices", src_pan, (176, 144), 20, "baseline", "ref=2:slices=4:scenecut=0"),
    ("p_cavlc_slice_max_mbs", src_pan, (176, 144), 20, "baseline", "ref=2:slice-max-mbs=7:scenecut=0"),
    ("p_cavlc_intra_mbs", src_cuts, (176, 144), 30, "baseline", "ref=2:scenecut=0:keyint=250"),
    ("p_cavlc_constrained_intra", src_cuts, (176, 144), 30, "baseline",
     "ref=2:scenecut=0:keyint=250:constrained-intra=1"),
    ("p_cavlc_qp_low", src_pan, (176, 144), 12, "baseline", "qp=8:ref=2:scenecut=0"),
    ("p_cavlc_qp_high", src_pan, (176, 144), 20, "baseline", "qp=44:ref=2:scenecut=0"),
    ("p_cavlc_chroma_qp_deblock_offsets", src_pan, (176, 144), 20, "baseline",
     "ref=2:scenecut=0:chroma-qp-offset=4:deblock=3,-2"),
    ("p_cabac_nodeblock", src_pan, (176, 144), 24, "main", "no-deblock=1:bframes=0:ref=1:partitions=all:scenecut=0"),
    ("p_cabac", src_pan, (176, 144), 24, "main", "bframes=0:ref=3:partitions=all:scenecut=0"),
    ("p_cabac_idc0", src_pan, (176, 144), 16, "main", "bframes=0:ref=2:cabac-idc=0:scenecut=0"),
    ("p_cabac_idc1", src_pan, (176, 144), 16, "main", "bframes=0:ref=2:cabac-idc=1:scenecut=0"),
    ("p_cabac_idc2", src_pan, (176, 144), 16, "main", "bframes=0:ref=2:cabac-idc=2:scenecut=0"),
    ("p_cabac_intra_mbs", src_cuts, (176, 144), 30, "main", "bframes=0:ref=2:scenecut=0:keyint=250"),
    ("p_cabac_constrained_intra", src_cuts, (176, 144), 30, "main",
     "bframes=0:ref=2:scenecut=0:keyint=250:constrained-intra=1"),
    ("p_cabac_slices", src_pan, (176, 144), 20, "main", "bframes=0:ref=2:slice-max-mbs=7:scenecut=0"),
    ("p_cavlc_weighted", src_fade, (176, 144), 45, "main", "cabac=0:bframes=0:ref=3:weightp=2:scenecut=0"),
    ("p_cabac_weighted", src_fade, (176, 144), 45, "main", "bframes=0:ref=3:weightp=2:scenecut=0"),
    ("b_cavlc_spatial_nodeblock", src_pan, (176, 144), 24, "main",
     "cabac=0:no-deblock=1:bframes=2:b-adapt=0:b-pyramid=none:direct=spatial:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cavlc_spatial", src_pan, (176, 144), 24, "main",
     "cabac=0:bframes=2:b-adapt=0:b-pyramid=none:direct=spatial:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cavlc_temporal", src_pan, (176, 144), 24, "main",
     "cabac=0:bframes=2:b-adapt=0:b-pyramid=none:direct=temporal:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cabac_spatial", src_pan, (176, 144), 24, "main",
     "bframes=2:b-adapt=0:b-pyramid=none:direct=spatial:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cabac_temporal", src_pan, (176, 144), 24, "main",
     "bframes=2:b-adapt=0:b-pyramid=none:direct=temporal:weightb=0:weightp=0:ref=2:partitions=all:scenecut=0"),
    ("b_cabac_idc1", src_pan, (176, 144), 16, "main", "bframes=2:b-adapt=0:cabac-idc=1:ref=2:scenecut=0"),
    ("b_cabac_idc2", src_pan, (176, 144), 16, "main", "bframes=2:b-adapt=0:cabac-idc=2:ref=2:scenecut=0"),
    ("b_cavlc_pyramid", src_pan, (176, 144), 40, "main",
     "cabac=0:bframes=3:b-adapt=0:b-pyramid=normal:ref=4:weightb=0:weightp=0:scenecut=0"),
    ("b_cabac_pyramid", src_pan, (176, 144), 40, "main",
     "bframes=3:b-adapt=0:b-pyramid=normal:ref=4:weightb=0:weightp=0:scenecut=0"),
    ("b_cabac_pyramid_strict", src_pan, (176, 144), 40, "main",
     "bframes=3:b-adapt=0:b-pyramid=strict:ref=4:weightb=0:weightp=0:scenecut=0"),
    ("b_cavlc_implicit_weight", src_fade, (176, 144), 45, "main",
     "cabac=0:bframes=3:b-adapt=0:b-pyramid=normal:ref=3:weightb=1:weightp=0:scenecut=0"),
    ("b_cabac_implicit_weight", src_fade, (176, 144), 45, "main",
     "bframes=3:b-adapt=0:b-pyramid=normal:ref=3:weightb=1:weightp=0:scenecut=0"),
    ("b_cabac_weightp_weightb", src_fade, (176, 144), 45, "main",
     "bframes=2:b-adapt=0:ref=3:weightb=1:weightp=2:scenecut=0"),
    ("b_cabac_intra_mbs", src_cuts, (176, 144), 30, "main", "bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("b_cavlc_intra_mbs", src_cuts, (176, 144), 30, "main", "cabac=0:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("b_cabac_slices", src_pan, (176, 144), 24, "main", "bframes=2:b-adapt=0:ref=2:slice-max-mbs=7:scenecut=0"),
    ("b_cavlc_slices", src_pan, (176, 144), 24, "main", "cabac=0:bframes=2:b-adapt=0:ref=2:slice-max-mbs=7:scenecut=0"),
    ("b_cabac_open_gop", src_pan, (176, 144), 40, "main", "bframes=2:b-adapt=0:ref=2:keyint=12:min-keyint=12:open-gop=1:scenecut=0"),
    ("high_cavlc_8x8", src_pan, (176, 144), 24, "high",
     "cabac=0:8x8dct=1:bframes=2:b-adapt=0:ref=3:partitions=all:scenecut=0"),
    ("high_cabac_8x8", src_pan, (176, 144), 24, "high", "8x8dct=1:bframes=2:b-adapt=0:ref=3:partitions=all:scenecut=0"),
    ("high_cabac_8x8_intra_mbs", src_cuts, (176, 144), 30, "high", "8x8dct=1:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("high_cavlc_8x8_intra_mbs", src_cuts, (176, 144), 30, "high",
     "cabac=0:8x8dct=1:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250"),
    ("high_cabac_8x8_constrained_intra", src_cuts, (176, 144), 30, "high",
     "8x8dct=1:bframes=2:b-adapt=0:ref=2:scenecut=0:keyint=250:constrained-intra=1"),
    ("high_cabac_cqm_jvt", src_pan, (176, 144), 24, "high", "8x8dct=1:cqm=jvt:bframes=2:b-adapt=0:ref=2:scenecut=0"),
    ("high_cavlc_cqm_jvt", src_pan, (176, 144), 24, "high", "cabac=0:8x8dct=1:cqm=jvt:bframes=2:b-adapt=0:ref=2:scenecut=0"),
    ("high_cabac_defaults", src_pan, (320, 240), 30, "high", ""),
    ("high_cabac_crop", src_pan, (322, 182), 20, "high", "bframes=2:ref=3"),
    ("pcm_cavlc", src_noise, (64, 48), 6, "main", "cabac=0:qp=1:bframes=1:b-adapt=0:ref=1:scenecut=0"),
    ("pcm_cabac", src_noise, (64, 48), 6, "main", "qp=1:bframes=1:b-adapt=0:ref=1:scenecut=0"),
]


# --------------------------------------------------------------------------
# Annex B -> bundle
# --------------------------------------------------------------------------

def split_annexb(data):
    """Return the NAL units of an Annex B byte stream (without start codes)."""
    nals = []
    i = 0
    n = len(data)
    starts = []
    while True:
        j = data.find(b"\x00\x00\x01", i)
        if j < 0:
            break
        starts.append(j)
        i = j + 3
    for k, s in enumerate(starts):
        end = starts[k + 1] if k + 1 < len(starts) else n
        nal = data[s + 3:end]
        # Bytes before the next start code that are zero belong to that
        # start code (zero_byte / trailing_zero_8bits), not to this NAL.
        if k + 1 < len(starts):
            nal = nal.rstrip(b"\x00")
        if nal:
            nals.append(nal)
    return nals


def first_ue(payload):
    """First ue(v) of a NAL payload (first_mb_in_slice of a slice)."""
    bitpos = 0

    def bit():
        nonlocal bitpos
        b = (payload[bitpos >> 3] >> (7 - (bitpos & 7))) & 1
        bitpos += 1
        return b

    zeros = 0
    while bit() == 0:
        zeros += 1
    v = 0
    for _ in range(zeros):
        v = (v << 1) | bit()
    return (1 << zeros) - 1 + v


def group_access_units(nals):
    """Group NAL units into access units (frames only, no redundant pictures)."""
    sps, pps, aus = [], [], []
    cur, cur_has_slice = [], False
    for nal in nals:
        t = nal[0] & 0x1F
        starts_new = False
        if t in (1, 5):
            starts_new = cur_has_slice and first_ue(nal[1:]) == 0
        elif t in (6, 7, 8, 9):
            starts_new = cur_has_slice
        if starts_new:
            aus.append(cur)
            cur, cur_has_slice = [], False
        if t == 7 and nal not in sps:
            sps.append(nal)
        if t == 8 and nal not in pps:
            pps.append(nal)
        if t in (1, 5):
            cur_has_slice = True
        cur.append(nal)
    if cur_has_slice:
        aus.append(cur)
    return sps, pps, aus


def write_bundle(path, sps, pps, aus, times, timescale):
    out = bytearray(b"OMVB1\n")
    out += struct.pack(">BI", 4, timescale)
    out += struct.pack(">H", len(sps))
    for s in sps:
        out += struct.pack(">I", len(s)) + s
    out += struct.pack(">H", len(pps))
    for p in pps:
        out += struct.pack(">I", len(p)) + p
    out += struct.pack(">I", len(aus))
    for au, (pts, dts) in zip(aus, times):
        body = b"".join(struct.pack(">I", len(n)) + n for n in au)
        out += struct.pack(">qqI", pts, dts, len(body)) + body
    with open(path, "wb") as f:
        f.write(out)


# --------------------------------------------------------------------------
# One case
# --------------------------------------------------------------------------

def packet_times(mp4):
    r = must(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts,dts",
              "-of", "csv=p=0", mp4], "ffprobe")
    times = []
    for line in r.stdout.decode().split():
        pts, dts = line.split(",")[:2]
        times.append((int(pts), int(dts)))
    return times


def make_fixture(work, name, source, size, frames, profile, params):
    w, h = size
    mp4 = os.path.join(work, name + ".mp4")
    cmd = ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", source(w, h), "-frames:v", str(frames),
           "-c:v", "libx264", "-profile:v", profile, "-pix_fmt", "yuv420p", "-threads", "1"]
    if params:
        cmd += ["-x264-params", params]
    cmd += [mp4]
    must(cmd, "encode")
    h264 = os.path.join(work, name + ".h264")
    must(["ffmpeg", "-v", "error", "-y", "-i", mp4, "-c", "copy", "-bsf:v", "h264_mp4toannexb", "-f", "h264", h264],
         "annex b extraction")
    ref = os.path.join(work, name + ".ref.yuv")
    must(["ffmpeg", "-v", "error", "-y", "-f", "h264", "-i", h264, "-fps_mode", "passthrough",
          "-f", "rawvideo", "-pix_fmt", "yuv420p", ref], "reference decode")
    with open(h264, "rb") as f:
        sps, pps, aus = group_access_units(split_annexb(f.read()))
    times = packet_times(mp4)
    if len(times) != len(aus) or len(aus) != frames:
        raise SetupError("%s: %d packets, %d access units, %d frames requested" % (name, len(times), len(aus), frames))
    bundle = os.path.join(work, name + ".bundle")
    write_bundle(bundle, sps, pps, aus, times, 15360)
    return bundle, ref, aus


def compare(out_path, ref_path, size, frames):
    w, h = size
    fsize = w * h * 3 // 2
    with open(out_path, "rb") as f:
        got = f.read()
    with open(ref_path, "rb") as f:
        ref = f.read()
    if len(ref) != fsize * frames:
        raise SetupError("reference has %d bytes, expected %d" % (len(ref), fsize * frames))
    if len(got) != len(ref):
        return "output has %d bytes, reference %d" % (len(got), len(ref))
    if got == ref:
        return None
    for i in range(frames):
        a = got[i * fsize:(i + 1) * fsize]
        b = ref[i * fsize:(i + 1) * fsize]
        if a != b:
            pos = next(k for k in range(fsize) if a[k] != b[k])
            if pos < w * h:
                where = "luma x=%d y=%d" % (pos % w, pos // w)
            else:
                c = pos - w * h
                plane = "cb" if c < (w // 2) * (h // 2) else "cr"
                c %= (w // 2) * (h // 2)
                where = "%s x=%d y=%d" % (plane, c % (w // 2), c // (w // 2))
            ndiff = sum(1 for k in range(fsize) if a[k] != b[k])
            return "first mismatch in output frame %d at %s (%d differing bytes in that frame)" % (i, where, ndiff)
    return "mismatch"


def run_case(work, case):
    name, source, size, frames, profile, params = case
    bundle, ref, aus = make_fixture(work, name, source, size, frames, profile, params)
    out = os.path.join(work, name + ".out.yuv")
    r = run([HARNESS, bundle, out])
    text = r.stdout.decode("utf-8", "replace").strip()
    if r.returncode != 0:
        return "backend returned: %s %s" % (text.splitlines()[-1] if text else "", r.stderr.decode("utf-8", "replace")[-400:])
    lines = text.splitlines()
    if lines[0] != "frames %d" % frames:
        return "expected %d frames, got '%s'" % (frames, lines[0])
    return compare(out, ref, size, frames)


def slice_kinds(aus):
    kinds = set()
    for au in aus:
        for nal in au:
            if (nal[0] & 0x1F) in (1, 5):
                payload = nal[1:]
                state = {"pos": 0}

                def ue():
                    zeros = 0
                    while ((payload[state["pos"] >> 3] >> (7 - (state["pos"] & 7))) & 1) == 0:
                        zeros += 1
                        state["pos"] += 1
                    state["pos"] += 1
                    v = 0
                    for _ in range(zeros):
                        v = (v << 1) | ((payload[state["pos"] >> 3] >> (7 - (state["pos"] & 7))) & 1)
                        state["pos"] += 1
                    return (1 << zeros) - 1 + v

                ue()
                kinds.add("PBI"[ue() % 5])
    return "".join(sorted(kinds))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("-k", default="", help="run only cases whose name contains this text")
    ap.add_argument("--keep", action="store_true", help="keep the work directory")
    args = ap.parse_args()

    for tool in ("cargo", "ffmpeg", "ffprobe"):
        if shutil.which(tool) is None:
            print("cannot run: %s not found" % tool)
            return 2
    enc = run(["ffmpeg", "-hide_banner", "-encoders"]).stdout.decode("utf-8", "replace")
    if "libx264" not in enc:
        print("cannot run: this ffmpeg has no libx264 encoder")
        return 2
    b = run(["cargo", "build", "--release", "--example", "h264_bundle_decode"], cwd=ROOT)
    if b.returncode != 0:
        print("cannot run: building the harness failed\n" + b.stderr.decode("utf-8", "replace")[-3000:])
        return 2

    work = tempfile.mkdtemp(prefix="omva-h264-")
    passed, failed = 0, 0
    try:
        for case in CASES:
            if args.k not in case[0]:
                continue
            try:
                problem = run_case(work, case)
            except SetupError as e:
                print("cannot run case %s: %s" % (case[0], e))
                return 2
            if problem is None:
                passed += 1
                print("PASS  %s" % case[0])
            else:
                failed += 1
                print("FAIL  %s: %s" % (case[0], problem))
    finally:
        if args.keep:
            print("work directory: %s" % work)
        else:
            shutil.rmtree(work, ignore_errors=True)
    print("%d passed, %d failed" % (passed, failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
