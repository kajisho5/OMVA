#!/usr/bin/env python3
"""Definition-based tests for black (black-frame detection, docs/black-spec.md).

Each case encodes a short synthetic clip with ffmpeg + libx264, lets ffmpeg
decode the same file again on one thread, and derives the whole expected
report from those pictures and from ffprobe's timestamps with the code in
this file: the luma threshold, the black pixels of every picture, which
pictures are black, the runs, the minimum-duration rule, the seconds and the
summary. black's report must agree with it field by field. Nothing here
shares code with the component, and the arithmetic uses exact fractions.

Files with an edit list are made from such a clip. When they show which of its
pictures is calculated from the numbers the edit list was made with, not taken
from ffmpeg or ffprobe.

What the report exposes is compared: with a minimum duration of 0 the
segments say exactly which pictures black took for black, the black_recount
check carries the total number of black pixels, and min_black_ratio carries
the smallest count of each segment. With another minimum duration, black leaves
out pictures that no segment can contain (section 4.4). How many it examined and
their black pixels then have to lie within the limits given by the definition.

A case also names what its clip must contain (pictures out of decoding
order, several IDR access units, a single one, non-IDR I pictures, full
range, ...). The runner checks the generated file for it before the
comparison; a clip that lacks it makes the test stop as "cannot run".

The remaining cases cover the three output formats, repeatability, the
error surface, the usage record and the difference from ffmpeg blackdetect
stated in the specification (section 10).

Fixtures are generated at run time into a temporary directory and never
committed. Requirements: cargo, ffmpeg built with libx264, ffprobe.

    python3 tests/black/run_tests.py            # all cases
    python3 tests/black/run_tests.py -k range   # cases whose name contains "range"
    python3 tests/black/run_tests.py --keep     # keep the work directory

Exit status: 0 all cases passed, 1 at least one case failed, 2 the test
could not run (missing tool, fixture generation failed).
"""

import argparse
import copy
import csv
import io
import json
import math
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from fractions import Fraction

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True  # keep the test directory free of __pycache__
ROOT = os.path.dirname(os.path.dirname(HERE))
BLACK = os.path.join(ROOT, "target", "release", "black")

# The reference decode runs on one thread (the same choice as tests/h264).
REFERENCE_THREADS = ["-threads", "1"]

DEFAULT_P, DEFAULT_R, DEFAULT_D = "0.10", "0.98", "2.0"


class SetupError(Exception):
    pass


def run(cmd, **kw):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kw)


def must(cmd, what):
    r = run(cmd)
    if r.returncode != 0:
        raise SetupError("%s failed: %s\n%s" % (what, " ".join(cmd), r.stderr.decode("utf-8", "replace")[-2000:]))
    return r


def black(args, env_extra=None):
    env = dict(os.environ)
    env.pop("OMVA_USAGE_LOG", None)
    env.pop("XDG_STATE_HOME", None)
    if env_extra:
        env.update(env_extra)
    r = run([BLACK] + args, env=env)
    return r.returncode, r.stdout.decode("utf-8", "replace"), r.stderr.decode("utf-8", "replace")


# --------------------------------------------------------------------------
# Clip sources (ffmpeg lavfi graphs). All content is synthetic.
# --------------------------------------------------------------------------

def src_runs(w, h, rate, runs):
    # A moving test pattern, covered by a black box on the pictures of `runs`
    # (pairs of first picture and one past the last picture).
    cond = "+".join("between(n,%d,%d)" % (a, b - 1) for a, b in runs)
    return ("testsrc2=size=%dx%d:rate=%s,drawbox=x=0:y=0:w=iw:h=ih:color=black:t=fill:enable='%s'"
            % (w, h, rate, cond))


def src_black(w, h, rate):
    return "color=c=black:size=%dx%d:rate=%s" % (w, h, rate)


def src_pattern(w, h, rate):
    return "testsrc2=size=%dx%d:rate=%s" % (w, h, rate)


def src_dim(w, h, rate, base, step_div):
    # Noisy dark pictures that get brighter from picture to picture, so that
    # the share of black pixels takes many different values around a threshold.
    return ("color=c=gray:size=%dx%d:rate=%s,format=yuv420p,"
            "geq=lum='clip(%d+N/%d+random(1)*16-8,0,255)':cb=128:cr=128" % (w, h, rate, base, step_div))


def src_wipe(w, h, rate, per):
    # A black area that grows from the left edge until it covers the picture.
    return ("testsrc2=size=%dx%d:rate=%s,format=yuv420p,"
            "geq=lum='if(lt(X,W*N/%d),16,lum(X,Y))':cb='cb(X,Y)':cr='cr(X,Y)'" % (w, h, rate, per))


def src_ramp_full(w, h, rate):
    # Full-range pictures whose luma starts at 0 and rises by about one per picture.
    return ("color=c=gray:size=%dx%d:rate=%s,format=yuvj420p,"
            "geq=lum='clip(N+random(1)*6-3,0,255)':cb=128:cr=128" % (w, h, rate))


def src_irregular(w, h, runs):
    # Pictures 40 ms apart with an extra 0, 7 or 14 ms, so that the picture
    # durations differ (variable frame rate).
    return src_runs(w, h, "25", runs) + ",settb=1/1000,setpts='N*40+mod(N,3)*7'"


# --------------------------------------------------------------------------
# Fixtures
# --------------------------------------------------------------------------

class Clip:
    """One generated file and what ffprobe and ffmpeg say about one of its video streams."""

    def __init__(self, path, stream=0):
        self.path = path
        r = must(["ffprobe", "-v", "error", "-select_streams", "v:%d" % stream, "-show_entries",
                  "stream=width,height,pix_fmt,color_range,time_base:packet=pts,dts,duration,flags",
                  "-of", "json", path], "ffprobe")
        j = json.loads(r.stdout.decode("utf-8"))
        if len(j.get("streams", [])) != 1:
            raise SetupError("%s: video stream %d not found" % (path, stream))
        s = j["streams"][0]
        self.width, self.height = int(s["width"]), int(s["height"])
        if s["pix_fmt"] not in ("yuv420p", "yuvj420p"):
            raise SetupError("%s: unexpected pixel format %s" % (path, s["pix_fmt"]))
        self.full = s["pix_fmt"] == "yuvj420p" or s.get("color_range") == "pc"
        num, den = s["time_base"].split("/")
        if num != "1":
            raise SetupError("%s: unexpected time base %s" % (path, s["time_base"]))
        self.timescale = int(den)
        # Packets come in decoding order.
        self.pts = [int(p["pts"]) for p in j["packets"]]
        self.dur = [int(p["duration"]) for p in j["packets"]]
        self.key = ["K" in p["flags"] for p in j["packets"]]
        self.count = len(self.pts)
        self.stream = stream
        self._planes = None
        # When the movie shows which picture: (from, until, number in
        # presentation order), in seconds, and in which unit the report counts.
        order = sorted(range(self.count), key=lambda i: (self.pts[i], i))
        ticks = [self.pts[i] for i in order]
        ticks.append(ticks[-1] + self.dur[order[-1]])
        seconds = [Fraction(t, self.timescale) for t in ticks]
        self.shows = list(zip(seconds, seconds[1:], range(self.count)))
        self.unit = self.timescale

    def edited(self, work, path, shows, unit=None):
        """Another file with the same pictures, which the movie shows as `shows` says."""
        self.luma_planes(work)
        other = copy.copy(self)
        other.path, other.shows, other.unit = path, shows, unit or self.timescale
        return other

    def luma_planes(self, work):
        """The Y plane of every picture ffmpeg decodes, in presentation order."""
        if self._planes is None:
            out = os.path.join(work, "ref-%s-%d.yuv" % (os.path.basename(self.path), self.stream))
            # No -pix_fmt: the pictures are written as decoded, without a range conversion.
            must(["ffmpeg", "-v", "error", "-y"] + REFERENCE_THREADS + ["-i", self.path, "-map",
                  "0:v:%d" % self.stream, "-fps_mode", "passthrough", "-f", "rawvideo", out], "reference decode")
            w, h = self.width, self.height
            size = w * h + 2 * ((w + 1) // 2) * ((h + 1) // 2)
            data = open(out, "rb").read()
            os.remove(out)
            if len(data) != size * self.count:
                raise SetupError("%s: ffmpeg decoded %d bytes, expected %d pictures of %d bytes"
                                 % (self.path, len(data), self.count, size))
            self._planes = [data[i * size:i * size + w * h] for i in range(self.count)]
        return self._planes


def encode(work, name, graph, frames, enc, ext="mp4", pix_fmt="yuv420p", extra_out=()):
    path = os.path.join(work, "%s.%s" % (name, ext))
    cmd = (["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", graph, "-frames:v", str(frames),
            "-c:v", "libx264", "-pix_fmt", pix_fmt] + list(enc) + list(extra_out) + [path])
    must(cmd, "encoding " + name)
    return path


def picture_starts(work, path):
    """Slice kinds of the first slice of every picture: 'idr', 'i' or 'other'."""
    es = os.path.join(work, "es-" + os.path.basename(path) + ".264")
    must(["ffmpeg", "-v", "error", "-y", "-i", path, "-map", "0:v:0", "-c", "copy", "-bsf:v", "h264_mp4toannexb",
          "-f", "h264", es], "extracting the elementary stream")
    data = open(es, "rb").read()
    os.remove(es)
    kinds = []
    for m in re.finditer(b"\x00\x00\x01", data):
        i = m.end()
        if i + 1 >= len(data):
            continue
        nal_type = data[i] & 0x1F
        if nal_type not in (1, 5):
            continue
        b = data[i + 1]
        if not b & 0x80:           # first_mb_in_slice is not 0: not the first slice of a picture
            continue
        # slice_type is the next ue(v); the values 0 to 9 fit in the rest of this byte.
        rest = (b << 1) & 0xFF
        zeros = 0
        while zeros < 4 and not (rest << zeros) & 0x80:
            zeros += 1
        value = ((rest << zeros) & 0xFF) >> (7 - zeros)
        slice_type = value - 1
        if nal_type == 5:
            kinds.append("idr")
        elif slice_type in (2, 7):
            kinds.append("i")
        else:
            kinds.append("other")
    return kinds


# --------------------------------------------------------------------------
# The definition (docs/black-spec.md section 5 and 6), written out again
# --------------------------------------------------------------------------

def canonical(text):
    whole, _, frac = text.partition(".")
    whole = whole.lstrip("0") or "0"
    frac = frac.rstrip("0") or "0"
    return whole + "." + frac


def fixed6(value):
    scaled = abs(value) * 1000000
    n = (scaled.numerator * 2 + scaled.denominator) // (scaled.denominator * 2)   # half away from zero
    return "%s%d.%06d" % ("-" if value < 0 and n else "", n // 1000000, n % 1000000)


def ceil_fraction(value):
    return -((-value.numerator) // value.denominator)


def expected_report(clip, work, track_index, p, r, d):
    planes = clip.luma_planes(work)
    w, h, n, ts = clip.width, clip.height, len(clip.shows), clip.unit
    fp, fr, fd = Fraction(p), Fraction(r), Fraction(d)
    if clip.full:
        threshold = (fp * 255).numerator // (fp * 255).denominator
    else:
        threshold = 16 + (fp * 219).numerator // (fp * 219).denominator
    brighter = bytes(range(threshold + 1, 256))
    # What is left has a value of T or less.
    shown = {number: len(planes[number].translate(None, brighter)) for _, _, number in clip.shows}
    counts = [shown[number] for _, _, number in clip.shows]
    is_black = [Fraction(b, w * h) >= fr for b in counts]
    start = [a * ts for a, _, _ in clip.shows]
    end = [b * ts for _, b, _ in clip.shows]
    if any(t.denominator != 1 for t in start + end):
        raise SetupError("%s: a time is not a whole number of units of 1/%d s" % (clip.path, ts))

    segments = []
    j = 0
    while j < n:
        if not is_black[j]:
            j += 1
            continue
        e = j + 1
        while e < n and is_black[e] and start[e] == end[e - 1]:
            e += 1
        if (end[e - 1] - start[j]) / ts >= fd:
            segments.append({
                "start_frame": str(j), "end_frame": str(e), "frames": str(e - j),
                "start_pts": str(start[j]), "end_pts": str(end[e - 1]),
                "start": fixed6(start[j] / ts), "end": fixed6(end[e - 1] / ts),
                "duration": fixed6((end[e - 1] - start[j]) / ts),
                "min_black_ratio": fixed6(min(Fraction(counts[k], w * h) for k in range(j, e))),
            })
        j = e
    black_ticks = sum(int(s["end_pts"]) - int(s["start_pts"]) for s in segments)
    span = sum(b - a for a, b in zip(start, end))
    # Each picture counts once, however often the movie shows it. All of them are
    # examined, or at least those of the segments.
    total, decoded = str(sum(shown.values())), str(len(shown))
    inside = {clip.shows[k][2] for s in segments for k in range(int(s["start_frame"]), int(s["end_frame"]))}
    least = (len(inside), sum(shown[number] for number in inside))
    return {
        "omva": {"component": "black", "version": "0.1.0", "output_version": "1"},
        "input": {"path": clip.path, "track_index": str(track_index), "codec_name": "h264",
                  "backend_id": "omva-cpu-h264", "width": str(w), "height": str(h),
                  "range": "full" if clip.full else "limited", "timescale": str(ts), "frames": str(n),
                  "duration": fixed6(Fraction(span, ts))},
        "parameters": {"pixel_threshold": canonical(p), "luma_threshold": str(threshold),
                       "picture_ratio": canonical(r), "min_black_pixels": str(ceil_fraction(fr * w * h)),
                       "min_duration": canonical(d)},
        "segments": segments,
        "summary": {"segment_count": str(len(segments)),
                    "black_frames": str(sum(int(s["frames"]) for s in segments)),
                    "total_black_duration": fixed6(Fraction(black_ticks, ts)),
                    "black_ratio": fixed6(Fraction(black_ticks, span) if span else Fraction(0)),
                    "examined_frames": decoded},
        "verified": True,
        "checks": [
            {"name": "frame_count", "expected": decoded, "actual": decoded, "ok": True},
            {"name": "black_recount", "expected": total, "actual": total, "ok": True},
            {"name": "segments_rescan", "expected": str(len(segments)), "actual": str(len(segments)), "ok": True},
            {"name": "segments_consistency", "expected": "consistent", "actual": "consistent", "ok": True},
        ],
    }, is_black, least


def take_examined(expected, least, actual, d):
    """Take what depends on the choice of the examined pictures from the report if
    it is within its limits. With a minimum duration of 0, all are examined."""
    try:
        frames, recount = actual["summary"]["examined_frames"], actual["checks"][1]
        pixels = recount["expected"]
        limits = [(least[0], int(expected["summary"]["examined_frames"]), int(frames)),
                  (least[1], int(expected["checks"][1]["expected"]), int(pixels))]
    except (KeyError, IndexError, TypeError, ValueError):
        return
    if Fraction(d) > 0 and all(low <= value <= high for low, high, value in limits):
        expected["summary"]["examined_frames"] = frames
        expected["checks"][1].update(expected=pixels, actual=pixels)


def parse_report(text):
    # Numbers are kept as written, so that 1.000000 and 1.0 are told apart.
    return json.loads(text, parse_float=str, parse_int=str)


def difference(expected, actual, where="report"):
    if isinstance(expected, dict) and isinstance(actual, dict):
        if list(expected) != list(actual):
            return "%s: fields %s, expected %s" % (where, list(actual), list(expected))
        for k in expected:
            d = difference(expected[k], actual[k], "%s.%s" % (where, k))
            if d:
                return d
        return None
    if isinstance(expected, list) and isinstance(actual, list):
        if len(expected) != len(actual):
            return "%s: %d entries, expected %d: %s" % (where, len(actual), len(expected), json.dumps(actual)[:600])
        for i, (e, a) in enumerate(zip(expected, actual)):
            d = difference(e, a, "%s[%d]" % (where, i))
            if d:
                return d
        return None
    if expected != actual or type(expected) is not type(actual):
        return "%s: %r, expected %r" % (where, actual, expected)
    return None


def option_args(p, r, d):
    args = []
    if p is not None:
        args += ["--pixel-threshold", p]
    if r is not None:
        args += ["--picture-ratio", r]
    if d is not None:
        args += ["--min-duration", d]
    return args


def compare_with_definition(work, clip, settings, track_index=0, track_arg=None):
    """Run black with each (p, r, d) of `settings` (None = leave the option out) and compare."""
    for p, r, d in settings:
        args = option_args(p, r, d)
        if track_arg is not None:
            args += ["--track", str(track_arg)]
        code, out, err = black(args + [clip.path])
        label = "p=%s r=%s d=%s" % (p, r, d)
        if code != 0:
            return "%s: exit status %d: %s" % (label, code, err.strip()[:300])
        if err:
            return "%s: unexpected stderr: %s" % (label, err.strip()[:300])
        expected, _, least = expected_report(clip, work, track_index, p or DEFAULT_P, r or DEFAULT_R, d or DEFAULT_D)
        try:
            actual = parse_report(out)
        except ValueError as e:
            return "%s: the report is not JSON: %s" % (label, e)
        take_examined(expected, least, actual, d or DEFAULT_D)
        d = difference(expected, actual)
        if d:
            return "%s: %s" % (label, d)
    return None


def black_runs(is_black):
    runs, j, n = [], 0, len(is_black)
    while j < n:
        if is_black[j]:
            e = j
            while e < n and is_black[e]:
                e += 1
            runs.append((j, e))
            j = e
        else:
            j += 1
    return runs


def require(condition, what):
    if not condition:
        raise SetupError("the generated clip does not have what the case needs: " + what)


# --------------------------------------------------------------------------
# Cases: comparison with the definition
# --------------------------------------------------------------------------

# 0.4 s is exactly the first run of the clip below (12 pictures at 30 per second).
RUN_SETTINGS = [(None, None, None), (None, None, "0"), (None, None, "0.5"), (None, None, "0.4"),
                (None, None, "0.400001"), (None, None, "0.333333"), ("0.10", "0.98", "2")]
RUNS = [(0, 12), (30, 50), (80, 90)]


def base_clip(work, cache):
    if "base" not in cache:
        path = encode(work, "runs", src_runs(176, 144, "30", RUNS), 90, ["-g", "250", "-bf", "2"])
        cache["base"] = Clip(path)
    return cache["base"]


def case_runs(work, cache):
    clip = base_clip(work, cache)
    _, is_black, _ = expected_report(clip, work, 0, DEFAULT_P, DEFAULT_R, "0")
    require(black_runs(is_black) == RUNS, "black runs %s, found %s" % (RUNS, black_runs(is_black)))
    return compare_with_definition(work, clip, RUN_SETTINGS)


def case_all_black(work, cache):
    clip = Clip(encode(work, "all_black", src_black(176, 144, "25"), 40, ["-bf", "2"]))
    _, is_black, _ = expected_report(clip, work, 0, DEFAULT_P, DEFAULT_R, "0")
    require(all(is_black), "only black pictures")
    return compare_with_definition(work, clip, [(None, None, None), (None, None, "0"), (None, None, "1.6"),
                                                (None, None, "1.600001"), ("0", "1", "0")])


def case_no_black(work, cache):
    clip = Clip(encode(work, "no_black", src_pattern(176, 144, "25"), 40, ["-bf", "2"]))
    _, is_black, _ = expected_report(clip, work, 0, DEFAULT_P, DEFAULT_R, "0")
    require(not any(is_black), "no black picture")
    # r = 0 makes every picture black whatever it shows.
    return compare_with_definition(work, clip, [(None, None, None), (None, None, "0"), (None, "0", "0"),
                                                ("1", "1", "0")])


def case_presentation_order(work, cache):
    # Run boundaries that fall on B pictures: a decoder-order scan would report other runs.
    runs = [(3, 8), (13, 14), (22, 31), (44, 48)]
    clip = Clip(encode(work, "reorder", src_runs(176, 144, "30", runs), 48,
                       ["-bf", "3", "-x264-params", "b-pyramid=normal:b-adapt=0:scenecut=0"]))
    require(any(a > b for a, b in zip(clip.pts, clip.pts[1:])), "pictures out of decoding order")
    require(min(clip.pts) == 0, "a first picture at time 0 (edit list applied)")
    _, is_black, _ = expected_report(clip, work, 0, DEFAULT_P, DEFAULT_R, "0")
    require(black_runs(is_black) == runs, "black runs %s, found %s" % (runs, black_runs(is_black)))
    in_decoding_order = [is_black[sorted(range(clip.count), key=lambda i: (clip.pts[i], i)).index(i)]
                         for i in range(clip.count)]
    require(black_runs(in_decoding_order) != runs, "runs that differ between decoding and presentation order")
    return compare_with_definition(work, clip, [(None, None, "0"), (None, None, "0.1"), (None, None, "0.3")])


def case_several_idr(work, cache):
    clip = Clip(encode(work, "several_idr", src_runs(176, 144, "30", [(7, 13), (18, 33), (55, 60)]), 60,
                       ["-g", "10", "-keyint_min", "10", "-bf", "2", "-x264-params", "scenecut=0"]))
    kinds = picture_starts(work, clip.path)
    require(kinds.count("idr") >= 5, "at least 5 IDR access units, found %d" % kinds.count("idr"))
    return compare_with_definition(work, clip, [(None, None, "0"), (None, None, "0.5"), (None, None, None)])


def case_single_idr(work, cache):
    clip = Clip(encode(work, "single_idr", src_runs(176, 144, "30", [(7, 13), (18, 33), (55, 60)]), 60,
                       ["-g", "1000", "-bf", "2", "-x264-params", "scenecut=0"]))
    kinds = picture_starts(work, clip.path)
    require(kinds.count("idr") == 1 and kinds[0] == "idr", "exactly one IDR access unit, the first")
    return compare_with_definition(work, clip, [(None, None, "0"), (None, None, "0.5")])


def case_open_gop(work, cache):
    # Open GOPs: later random access points are I pictures that are not IDR,
    # so the whole track is one request.
    clip = Clip(encode(work, "open_gop", src_runs(176, 144, "30", [(9, 14), (22, 27), (40, 48)]), 48,
                       ["-bf", "2", "-x264-params", "open-gop=1:keyint=12:min-keyint=12:scenecut=0"]))
    kinds = picture_starts(work, clip.path)
    require(kinds.count("idr") == 1 and kinds.count("i") >= 2,
            "one IDR access unit and non-IDR I pictures, found %d and %d" % (kinds.count("idr"), kinds.count("i")))
    return compare_with_definition(work, clip, [(None, None, "0"), (None, None, "0.2")])


def case_full_range(work, cache):
    clip = Clip(encode(work, "full_range", src_ramp_full(176, 144, "25"), 60,
                       ["-bf", "2", "-crf", "12", "-color_range", "pc"], pix_fmt="yuvj420p"))
    require(clip.full, "full range")
    _, is_black, _ = expected_report(clip, work, 0, DEFAULT_P, "0.5", "0")
    require(any(is_black) and not all(is_black), "black and other pictures at the full-range threshold")
    return compare_with_definition(work, clip, [(None, None, "0"), (None, "0.5", "0"), ("0.05", "0.5", "0"),
                                                ("0.2", "0.9", "0.4"), ("1", "1", "0"), ("0", "0.01", "0")])


def case_limited_range_thresholds(work, cache):
    clip = Clip(encode(work, "dim", src_dim(176, 144, "25", 24, 2), 60, ["-bf", "2", "-crf", "12"]))
    require(not clip.full, "limited range")
    planes = clip.luma_planes(work)
    shares = sorted(set(len(y.translate(None, bytes(range(38, 256)))) for y in planes))
    require(len(shares) >= 20, "many different shares of black pixels, found %d" % len(shares))
    settings = [(None, r, "0") for r in ("0", "0.01", "0.25", "0.5", "0.75", "0.98", "1")]
    settings += [(p, "0.5", "0") for p in ("0", "0.05", "0.0959", "0.096", "0.2", "0.999999999999999999", "1")]
    settings += [("0.15", "0.6", "0.2")]
    return compare_with_definition(work, clip, settings)


def case_exact_ratio(work, cache):
    # r is set to exactly the share of one picture, and to one pixel more.
    clip = Clip(encode(work, "wipe", src_wipe(160, 120, "25", 40), 48, ["-bf", "2", "-crf", "14"]))
    planes = clip.luma_planes(work)
    counts = [len(y.translate(None, bytes(range(38, 256)))) for y in planes]
    pixels = clip.width * clip.height
    partial = [c for c in counts if 0 < c < pixels]
    require(len(set(partial)) >= 10, "pictures that are partly black")
    target = sorted(set(partial))[len(set(partial)) // 2]
    # The share target / pixels need not have a finite decimal expansion, so the
    # two values of r are its 18-digit truncation and the next 18-digit number.
    scaled = Fraction(target, pixels) * 10 ** 18
    floor18 = scaled.numerator // scaled.denominator
    r_at_or_below = "0.%018d" % floor18            # <= target / pixels: that picture is black
    r_above = "0.%018d" % (floor18 + 1)            # > target / pixels: it is not
    black_at = [Fraction(c, pixels) >= Fraction(r_at_or_below) for c in counts]
    black_above = [Fraction(c, pixels) >= Fraction(r_above) for c in counts]
    require(black_at != black_above, "a picture whose share lies between the two values of r")
    return compare_with_definition(work, clip, [(None, r_at_or_below, "0"), (None, r_above, "0"),
                                                (None, "0.5", "0"), (None, "0.25", "0.2")])


def case_odd_size(work, cache):
    # 70x50 is coded as 80x64 and cropped: only the display region counts.
    clip = Clip(encode(work, "odd_size", src_runs(70, 50, "30", [(4, 9), (20, 30)]), 30, ["-bf", "2"]))
    require((clip.width, clip.height) == (70, 50), "70x50 pictures")
    return compare_with_definition(work, clip, [(None, None, "0"), (None, "1", "0"), (None, None, "0.3")])


def case_ntsc_rate(work, cache):
    # 24000/1001 pictures per second: seconds that have to be rounded.
    runs = [(0, 5), (11, 23), (40, 48)]
    clip = Clip(encode(work, "ntsc", src_runs(176, 144, "24000/1001", runs), 48, ["-bf", "2"]))
    require(Fraction(clip.dur[0], clip.timescale) == Fraction(1001, 24000), "a picture duration of 1001/24000 s")
    # 12 pictures are 0.5005 s: reported at 0.5005 and not at 0.500501.
    return compare_with_definition(work, clip, [(None, None, "0"), (None, None, "0.5005"), (None, None, "0.500501"),
                                                (None, None, "0.2085"), (None, None, "0.208542")])


def case_variable_durations(work, cache):
    runs = [(2, 6), (10, 11), (17, 24)]
    clip = Clip(encode(work, "irregular", src_irregular(176, 144, runs), 24,
                       ["-bf", "0", "-fps_mode", "passthrough", "-enc_time_base", "1:1000"],
                       extra_out=["-video_track_timescale", "1000"]))
    require(clip.timescale == 1000, "a timescale of 1000")
    require(clip.pts[:7] == [0, 47, 94, 120, 167, 214, 240], "pictures 47, 47 and 26 ms apart")
    # The runs last 146 ms, 26 ms and (to the end of the track) 240 ms plus the last picture.
    return compare_with_definition(work, clip, [(None, None, "0"), (None, None, "0.026"), (None, None, "0.027"),
                                                (None, None, "0.146"), (None, None, "0.1461"), (None, None, "0.25")])


def case_mov(work, cache):
    clip = Clip(encode(work, "container", src_runs(176, 144, "30", [(5, 20)]), 30, ["-bf", "2"], ext="mov"))
    return compare_with_definition(work, clip, [(None, None, "0"), (None, None, "0.5")])


def case_second_video_track(work, cache):
    a = encode(work, "track_a", src_runs(176, 144, "30", [(2, 9)]), 30, ["-bf", "2"])
    b = encode(work, "track_b", src_runs(128, 96, "25", [(11, 25)]), 30, ["-bf", "0"])
    tone = os.path.join(work, "tone.m4a")
    must(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-c:a", "aac", tone],
         "encoding the audio track")
    path = os.path.join(work, "two_video_tracks.mp4")
    must(["ffmpeg", "-v", "error", "-y", "-i", tone, "-i", a, "-i", b, "-map", "0:a", "-map", "1:v", "-map", "2:v",
          "-c", "copy", path], "muxing three tracks")
    first, second = Clip(path, 0), Clip(path, 1)
    require((second.width, second.height) == (128, 96), "a second video track of 128x96")
    # The audio track is track 0, so the video tracks are tracks 1 and 2 of the file.
    problem = compare_with_definition(work, first, [(None, None, "0")], track_index=1)
    if problem:
        return "default track: " + problem
    problem = compare_with_definition(work, first, [(None, None, "0")], track_index=1, track_arg=1)
    if problem:
        return "--track 1: " + problem
    problem = compare_with_definition(work, second, [(None, None, "0"), (None, None, "0.5")], track_index=2,
                                      track_arg=2)
    if problem:
        return "--track 2: " + problem
    code, out, err = black(["--track", "3", path])
    return expect_error(code, out, err, "invalid_argument", "track_out_of_range")


# --------------------------------------------------------------------------
# Cases: files with an edit list, and fragmented ones
# --------------------------------------------------------------------------

TENTH = Fraction(1, 10)


def box_at(data, typ):
    """The position and the size of the first box `typ`."""
    at = data.index(typ) - 4
    return at, struct.unpack_from(">I", data, at)[0]


def with_edits(src, dst, edits):
    """Give the only track of `src` the edit list `edits`: (duration in units of
    the movie, media time, speed). The samples lie in front of moov, so that
    their positions stay."""
    data = open(src, "rb").read()
    require(data.index(b"mdat") < data.index(b"moov"), "samples in front of moov")
    table = b"".join(struct.pack(">Iihh", d, m, speed, 0) for d, m, speed in edits)
    elst = struct.pack(">I4sII", 16 + len(table), b"elst", 0, len(edits)) + table
    edts = struct.pack(">I4s", 8 + len(elst), b"edts") + elst
    old, size = box_at(data, b"edts")
    moov, trak = box_at(data, b"moov")[0], box_at(data, b"trak")[0]
    data = bytearray(data[:old] + edts + data[old + size:])
    for at in (moov, trak):
        length = struct.unpack_from(">I", data, at)[0]
        struct.pack_into(">I", data, at, length + len(edts) - size)
    with open(dst, "wb") as f:
        f.write(data)
    return dst


def stream_copy(work, name, src, before=(), after=()):
    path = os.path.join(work, name)
    must(["ffmpeg", "-v", "error", "-y"] + list(before) + ["-i", src, "-c", "copy"] + list(after) + [path],
         "copying " + name)
    return path


def shown_from(begin, until, movie=Fraction(0), count=45):
    """What a part of the media from `begin` to `until` shows if it begins at
    `movie` and there are ten pictures per second."""
    shows = []
    for number in range(count):
        a, b = max(number * TENTH, begin), min((number + 1) * TENTH, until)
        if a < b:
            shows.append((movie + a - begin, movie + b - begin, number))
    return shows


def edit_clip(work, cache):
    """45 pictures at 10 per second, with an IDR access unit every 20 and B
    pictures. Its black runs lie across the places at which it is cut."""
    if "edit" not in cache:
        runs = [(0, 3), (12, 20), (24, 29), (40, 45)]
        clip = Clip(encode(work, "edit", src_runs(176, 144, "10", runs), 45,
                           ["-bf", "3", "-x264-params", "keyint=20:min-keyint=20:b-adapt=0:scenecut=0"]))
        _, is_black, _ = expected_report(clip, work, 0, DEFAULT_P, DEFAULT_R, "0")
        require(black_runs(is_black) == runs, "black runs %s, found %s" % (runs, black_runs(is_black)))
        require(clip.shows == shown_from(0, 5), "ten pictures per second from time 0 on")
        require(picture_starts(work, clip.path).count("idr") == 3, "three IDR access units")
        cache["edit"] = clip
    return cache["edit"]


def around_each_run(work, clip):
    """Settings with a minimum duration of 0, of each run, and of just more than it."""
    report, _, _ = expected_report(clip, work, 0, DEFAULT_P, DEFAULT_R, "0")
    ticks = {int(s["end_pts"]) - int(s["start_pts"]) for s in report["segments"]}
    settings = [(None, None, "0"), (None, None, None)]
    for length in sorted(ticks):
        scaled = Fraction(length, clip.unit) * 10 ** 18
        require(scaled.denominator == 1, "durations that are decimal numbers")
        for d in (scaled.numerator, scaled.numerator + 1):
            settings.append((None, None, "%d.%018d" % (d // 10 ** 18, d % 10 ** 18)))
    return settings


def case_hidden_pictures(work, cache):
    # Cut without re-encoding: the file has the pictures from the IDR access unit
    # at 2.0 s on, and hides those in front of 2.55 s.
    clip = edit_clip(work, cache)
    path = stream_copy(work, "hidden.mp4", clip.path, before=["-ss", "2.55"])
    packets = Clip(path)
    data = open(path, "rb").read()
    media_time = struct.unpack_from(">i", data, box_at(data, b"elst")[0] + 20)[0]
    # The first picture has a composition offset of two pictures.
    require(packets.count == 25 and media_time == Fraction("0.75") * packets.timescale,
            "25 pictures, and a movie that begins 0.55 s behind the first one")
    hidden = clip.edited(work, path, shown_from(Fraction("2.55"), 5))
    require(hidden.shows[0] == (0, TENTH / 2, 25) and len(hidden.shows) == 20, "20 pictures, the first one for 0.05 s")
    # Specification section 10, point 2: ffmpeg leaves out the picture within
    # which the movie begins, and shows all others 0.05 s too early.
    theirs = blackdetect(path, "0")
    if [(a, b) for a, b, _ in theirs] != [(0, 0.3), (1.4, 1.8)]:
        raise SetupError("ffmpeg blackdetect does not behave as section 10 describes for this version: %s" % theirs)
    report, _, _ = expected_report(hidden, work, 0, DEFAULT_P, DEFAULT_R, "0")
    require([(s["start"], s["end"]) for s in report["segments"]] == [("0.000000", "0.350000"), ("1.450000", "1.950000")],
            "black from 0 to 0.35 s and from 1.45 s to the end")
    return compare_with_definition(work, hidden, around_each_run(work, hidden))


def case_late_start(work, cache):
    # Nothing for half a second, as if the sound began earlier.
    clip = edit_clip(work, cache)
    late = clip.edited(work, stream_copy(work, "late.mp4", clip.path, before=["-itsoffset", "0.5"]),
                       shown_from(0, 5, movie=5 * TENTH))
    report, _, _ = expected_report(late, work, 0, DEFAULT_P, DEFAULT_R, "0")
    require(report["segments"][0]["start"] == "0.500000" and report["input"]["duration"] == "4.500000",
            "a black run at 0.5 s, and pauses that do not count")
    return compare_with_definition(work, late, around_each_run(work, late))


def case_parts(work, cache):
    clip = edit_clip(work, cache)
    data = open(clip.path, "rb").read()
    movie = struct.unpack_from(">I", data, box_at(data, b"mvhd")[0] + 20)[0]
    require(movie == 1000, "a movie timescale of 1000")
    # The encoder's delay in front of the first picture.
    first = struct.unpack_from(">i", data, box_at(data, b"elst")[0] + 20)[0]

    def edited(name, parts, unit=None):
        """`parts`: (milliseconds, where they begin in the media in seconds, None for nothing)."""
        edits, shows, at = [], [], Fraction(0)
        for length, begin in parts:
            seconds = Fraction(length, 1000)
            if begin is None:
                edits.append((length, -1, 1))
            else:
                begin = Fraction(begin)
                media = begin * clip.timescale
                require(media.denominator == 1, "parts that begin at whole units")
                edits.append((length, first + int(media), 1))
                shows += shown_from(begin, begin + seconds, movie=at)
            at += seconds
        return clip.edited(work, with_edits(clip.path, os.path.join(work, name + ".mp4"), edits), shows, unit)

    # A pause within a black run ends it, also if black follows. Two parts
    # without a pause between them are one run, also if the pictures did not
    # belong together, and also if they are the same ones.
    joined = edited("parts", [(500, None), (200, 0), (300, None), (300, "1.2"), (400, "4.1"), (100, "3.0"),
                              (600, "1.3"), (600, "1.3")])
    report, _, _ = expected_report(joined, work, 0, DEFAULT_P, DEFAULT_R, "0")
    spans = [(s["start_frame"], s["end_frame"], s["start"], s["end"]) for s in report["segments"]]
    require(spans == [("0", "2", "0.500000", "0.700000"), ("2", "9", "1.000000", "1.700000"),
                      ("10", "22", "1.800000", "3.000000")], "runs that begin and end at pauses, found %s" % spans)
    problem = compare_with_definition(work, joined, around_each_run(work, joined))
    if problem:
        return problem

    # 0.73 s is not a whole number of units of the track's timescale, so the
    # report counts in the smallest unit that movie and track have in common.
    unit = math.lcm(movie, clip.timescale)
    require(unit != clip.timescale, "timescales that do not divide one another")
    finer = edited("finer", [(730, "1.25"), (470, "1.25")], unit)
    problem = compare_with_definition(work, finer, around_each_run(work, finer))
    if problem:
        return problem

    # Nothing, and a part at double speed.
    for name, edits, code in [("nothing", [(1000, -1, 1)], "no_samples"),
                              ("speed", [(500, first, 1), (500, first, 2)], "unsupported_edit_list")]:
        path = with_edits(clip.path, os.path.join(work, name + ".mp4"), edits)
        problem = expect_error(*black([path]), "unsupported_format", code)
        if problem:
            return "%s: %s" % (name, problem)
    return None


def case_fragments(work, cache):
    clip = edit_clip(work, cache)
    path = stream_copy(work, "fragments.mp4", clip.path,
                       after=["-movflags", "frag_keyframe+delay_moov+default_base_moof"])
    require(open(path, "rb").read().count(b"moof") >= 3, "three fragments")
    return compare_with_definition(work, clip.edited(work, path, clip.shows), RUN_SETTINGS)


def case_joined(work, cache):
    # Two recordings that ffmpeg joins: there is one configuration record, and
    # the samples have the parameter sets of the second recording.
    clip = edit_clip(work, cache)
    other = Clip(encode(work, "other", src_runs(176, 144, "10", [(0, 4), (15, 25)]), 25,
                        ["-bf", "0", "-x264-params", "keyint=10:min-keyint=10:cabac=0:ref=1:scenecut=0"]))
    names = os.path.join(work, "names.txt")
    with open(names, "w") as f:
        f.writelines("file '%s'\n" % c.path for c in (clip, other))
    path = stream_copy(work, "joined.mp4", names, before=["-f", "concat", "-safe", "0"])
    joined = clip.edited(work, path, shown_from(0, 7, count=70))
    joined._planes = clip.luma_planes(work) + other.luma_planes(work)
    # The black at the end of the first one goes on in the second one.
    report, _, _ = expected_report(joined, work, 0, DEFAULT_P, DEFAULT_R, "0")
    require(any((s["start_frame"], s["end_frame"]) == ("40", "49") for s in report["segments"]),
            "a black run from picture 40 to picture 48")
    return compare_with_definition(work, joined, around_each_run(work, joined))


def case_left_out(work, cache):
    # 300 pictures with a key frame in every 15th. Between those at 2 s, 4 s, ...
    # there is less time than the default minimum duration.
    path = encode(work, "left_out", src_runs(176, 144, "30", [(100, 165), (200, 210)]), 300,
                  ["-g", "15", "-keyint_min", "15", "-bf", "2", "-x264-params", "scenecut=0"])
    clip = Clip(path)
    examined = {}
    for d in ("0", "0.2", "2"):
        failure = compare_with_definition(work, clip, [(None, None, d)])
        if failure:
            return failure
        examined[d] = int(parse_report(black(["--min-duration", d, clip.path])[1])["summary"]["examined_frames"])
    # The 65 pictures of the segment have to be examined in any case.
    if not (examined["0"] == 300 and 65 < examined["2"] < 120 < examined["0.2"] < 300):
        return "examined pictures: %s" % examined
    return None


def case_memory(work, cache):
    # One IDR access unit in front of 200 pictures. All of them together take
    # 276 MB.
    clip = Clip(encode(work, "long", src_runs(1280, 720, "30", [(150, 200)]), 200,
                       ["-g", "1000", "-preset", "ultrafast"]))
    require(picture_starts(work, clip.path).count("idr") == 1, "exactly one IDR access unit")
    p = subprocess.Popen([BLACK, "--min-duration", "0", clip.path], stdout=subprocess.PIPE)
    segments = parse_report(p.stdout.read().decode("utf-8"))["segments"]
    _, status, usage = os.wait4(p.pid, 0)
    p.returncode = status
    if status != 0 or [(s["start_frame"], s["end_frame"]) for s in segments] != [("150", "200")]:
        return "exit status %d, segments %s" % (status, segments)
    megabytes = usage.ru_maxrss / (1 << 20 if sys.platform == "darwin" else 1 << 10)
    # Each thread may hold a picture, and the decoder its reference pictures.
    allowed = 60 + 2 * len(os.sched_getaffinity(0)) if hasattr(os, "sched_getaffinity") else 100
    return "%.0f MB in use, expected at most %d" % (megabytes, allowed) if megabytes > allowed else None


# --------------------------------------------------------------------------
# Cases: formats, repeatability, errors, usage record, ffmpeg blackdetect
# --------------------------------------------------------------------------

def case_formats(work, cache):
    clip = base_clip(work, cache)
    for extra in (["--min-duration", "0"], ["--min-duration", "5"]):
        code, out, err = black(extra + [clip.path])
        if code != 0:
            return "json: exit status %d: %s" % (code, err[:300])
        j = parse_report(out)

        code, out, err = black(extra + ["--format", "xml", clip.path])
        if code != 0:
            return "xml: exit status %d: %s" % (code, err[:300])
        root = ET.fromstring(out)

        def text(v):
            return {True: "true", False: "false"}.get(v, v) if isinstance(v, bool) else v

        def same(element, obj, where):
            got = dict(element.attrib)
            want = {k: text(v) for k, v in obj.items()}
            return None if got == want and list(got) == list(want) else "xml %s: %s, json has %s" % (where, got, want)

        head = {"component": "black", "version": j["omva"]["version"], "output_version": str(j["omva"]["output_version"])}
        if root.tag != "black" or root.attrib != {**head, "verified": text(j["verified"])}:
            return "xml: root element %s %s" % (root.tag, root.attrib)
        if [c.tag for c in root] != ["input", "parameters", "segments", "summary", "checks"]:
            return "xml: children %s" % [c.tag for c in root]
        segs, checks = root.find("segments"), root.find("checks")
        if len(segs) != len(j["segments"]) or len(checks) != len(j["checks"]):
            return "xml: %d segments and %d checks" % (len(segs), len(checks))
        for problem in ([same(root.find("input"), j["input"], "input"),
                         same(root.find("parameters"), j["parameters"], "parameters"),
                         same(root.find("summary"), j["summary"], "summary")]
                        + [same(e, o, "segment") for e, o in zip(segs, j["segments"])]
                        + [same(e, o, "check") for e, o in zip(checks, j["checks"])]):
            if problem:
                return problem

        code, out, err = black(extra + ["--format=csv", clip.path])
        if code != 0:
            return "csv: exit status %d: %s" % (code, err[:300])
        rows = list(csv.reader(io.StringIO(out)))
        # The last column of the input says what the movie lacks, which is nothing here.
        want = [["omva", *head.values()], ["input"] + list(j["input"].values()) + [""], ["parameters"] + list(j["parameters"].values())]
        want += [["segment"] + list(s.values()) for s in j["segments"]]
        want += [["summary"] + list(j["summary"].values())]
        want += [["check"] + [text(v) for v in c.values()] for c in j["checks"]]
        want += [["verified", text(j["verified"])]]
        if rows != want:
            return "csv: rows %s, json has %s" % (rows, want)
    return None


def case_repeatable(work, cache):
    clip = base_clip(work, cache)
    for fmt in ("json", "xml", "csv"):
        args = ["--format", fmt, "--min-duration", "0", clip.path]
        first = black(args)
        for threads in ("1", "7"):
            again = black(args, {"RAYON_NUM_THREADS": threads, "LC_ALL": "de_DE.UTF-8", "TZ": "Pacific/Kiritimati"})
            if again != first:
                return "%s: the report differs between runs" % fmt
        if first[0] != 0:
            return "%s: exit status %d" % (fmt, first[0])
    # The last value of a repeated option wins, and both option forms are accepted.
    a = black(["--min-duration", "9", "--min-duration=0", "--format=xml", "--format", "json", clip.path])
    b = black(["--min-duration", "0", clip.path])
    if a != b or a[0] != 0:
        return "repeated options and the --name=value form do not give the same report"
    return None


def expect_error(code, out, err, category, name):
    lines = err.splitlines()
    if code != 1 or out != "" or len(lines) != 1:
        return "expected exit status 1 with one line on stderr, got %d, stdout %r, stderr %r" % (code, out[:80], err[:300])
    try:
        e = json.loads(lines[0])["error"]
    except (ValueError, KeyError, TypeError):
        return "stderr is not an error object: %r" % lines[0][:300]
    fields = sorted(set(e) - {"details"})
    if (e.get("category"), e.get("code")) != (category, name) or fields != ["category", "code", "message"]:
        return "expected %s / %s, got %r" % (category, name, lines[0][:300])
    return None


def case_usage_errors(work, cache):
    clip = base_clip(work, cache)
    bad = [
        [], [clip.path, clip.path], ["--unknown", clip.path], ["-x", clip.path], ["--format"],
        ["--format", "yaml", clip.path], ["--format", "JSON", clip.path],
        ["--track", "0", clip.path], ["--track", "one", clip.path], ["--track", "-1", clip.path],
        ["--track", "99999999999999999999", clip.path],
        ["--pixel-threshold", "abc", clip.path], ["--pixel-threshold", "1e-1", clip.path],
        ["--pixel-threshold", ".5", clip.path], ["--pixel-threshold", "5.", clip.path],
        ["--pixel-threshold", "+0.5", clip.path], ["--pixel-threshold", "", clip.path],
        ["--picture-ratio", "0.5x", clip.path], ["--picture-ratio", "0.1234567890123456789", clip.path],
        ["--min-duration", "1234567890123", clip.path], ["--min-duration", "1,5", clip.path],
        ["--min-duration", "inf", clip.path], ["--min-duration", clip.path],
    ]
    for args in bad:
        code, out, err = black(args)
        shown = " ".join(a if a != clip.path else "<clip>" for a in args)
        if code != 2 or out != "":
            return "'%s': expected exit status 2 and no stdout, got %d %r %r" % (shown, code, out[:80], err[:200])
        error = json.loads(err)["error"] if len(err.splitlines()) == 1 else {}
        if error.get("category") != "usage" or not error["details"]["usage"].startswith("black "):
            return "'%s': expected a usage error on stderr, got %r" % (shown, err[:300])
    return None


def case_argument_values(work, cache):
    clip = base_clip(work, cache)
    missing = os.path.join(work, "no-such-file.mp4")
    for args in (["--pixel-threshold", "-0.1"], ["--pixel-threshold", "1.000000000000000001"],
                 ["--picture-ratio", "1.5"], ["--picture-ratio", "-0"], ["--min-duration", "-1"],
                 ["--min-duration", "-0.0"]):
        # The value is judged before the input is opened (specification 2.4).
        for path in (clip.path, missing):
            code, out, err = black(args + [path])
            problem = expect_error(code, out, err, "invalid_argument", "invalid_range")
            if problem:
                return "'%s': %s" % (" ".join(args), problem)
    # Values on the border of the range are accepted.
    for args in (["--pixel-threshold", "1"], ["--pixel-threshold", "0"], ["--picture-ratio", "1.000"],
                 ["--picture-ratio", "0"], ["--min-duration", "0"], ["--min-duration", "999999999999.5"]):
        code, out, err = black(args + [clip.path])
        if code != 0:
            return "'%s': exit status %d: %s" % (" ".join(args), code, err[:300])
    return None


def case_input_errors(work, cache):
    clip = base_clip(work, cache)
    checks = []

    checks.append(("a missing file", os.path.join(work, "no-such-file.mp4"), "io_error", "file_not_found"))

    empty = os.path.join(work, "empty.mp4")
    open(empty, "wb").close()
    checks.append(("an empty file", empty, "unsupported_format", "unsupported_format"))

    tone = os.path.join(work, "audio_only.mp4")
    must(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "sine=frequency=440:duration=1", "-c:a", "aac", tone],
         "encoding the audio-only file")
    checks.append(("a file without a video track", tone, "unsupported_format", "no_video_track"))
    for ext in ("wav", "mp3", "w64"):
        other = os.path.join(work, "tone." + ext)
        must(["ffmpeg", "-v", "error", "-y", "-i", tone] + (["-c:a", "pcm_s16le"] if ext != "mp3" else []) + [other],
             "writing the %s file" % ext)
        checks.append(("a file that is not MP4 or MOV (%s)" % ext, other, "unsupported_format", "unsupported_format"))

    other = os.path.join(work, "other_codec.mp4")
    must(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", src_pattern(176, 144, "25"), "-frames:v", "10",
          "-c:v", "mpeg4", other], "encoding the MPEG-4 part 2 file")
    checks.append(("a video track that is not avc1", other, "unsupported_format", "unsupported_codec"))

    data = open(clip.path, "rb").read()
    cut = os.path.join(work, "cut.mp4")
    with open(cut, "wb") as f:
        f.write(data[:len(data) - 300])
    checks.append(("a file cut short", cut, "corrupt_file", "truncated"))

    # Streams the decoder refuses: its error comes back unaltered.
    plain = open(encode(work, "baseline", src_pattern(176, 144, "25"), 10, ["-profile:v", "baseline"]), "rb").read()
    # The Extended profile (88) without the flag that Main decoders can read it, in the record and in the set.
    at = plain.index(b"avcC")
    record = plain[at:at + 40].replace(b"\x42\xc0", b"\x58\x00")
    extended = os.path.join(work, "extended.mp4")
    with open(extended, "wb") as f:
        f.write(plain[:at] + record + plain[at + 40:])
    checks.append(("the Extended profile", extended, "unsupported_format", "unsupported_profile"))

    for what, path, category, name in checks:
        code, out, err = black([path])
        problem = expect_error(code, out, err, category, name)
        if problem:
            return "%s: %s" % (what, problem)
    return None


def case_usage_record(work, cache):
    clip = base_clip(work, cache)
    log = os.path.join(work, "usage.jsonl")
    plain = black(["--min-duration", "0", clip.path])
    recorded = black(["--min-duration", "0", clip.path], {"OMVA_USAGE_LOG": log})
    if plain != recorded or plain[0] != 0:
        return "the usage record changes the run"
    black(["--picture-ratio", "2", clip.path], {"OMVA_USAGE_LOG": log})
    black([], {"OMVA_USAGE_LOG": log})
    text = open(log, encoding="utf-8").read()
    records = [json.loads(line) for line in text.splitlines() if line.strip()]
    if len(records) != 3 or any(r.get("tool") != "black" for r in records):
        return "expected three records of the tool black, got %s" % text[:400]
    if records[0].get("status") != "completed" or records[0].get("flags") != ["--min-duration"]:
        return "first record: %s" % json.dumps(records[0])
    if (records[1].get("kind"), records[1].get("reason")) != ("invalid_argument", "invalid_range"):
        return "second record: %s" % json.dumps(records[1])
    if records[2].get("kind") != "usage":
        return "third record: %s" % json.dumps(records[2])
    if os.path.basename(clip.path) in text or work in text:
        return "a path leaked into the usage record"
    return None


def blackdetect(path, d):
    r = must(["ffmpeg", "-hide_banner", "-nostats"] + REFERENCE_THREADS + ["-i", path, "-vf",
              "blackdetect=d=%s:pic_th=0.98:pix_th=0.10" % d, "-an", "-f", "null", "-"], "ffmpeg blackdetect")
    found = []
    for m in re.finditer(r"black_start:(\S+) black_end:(\S+) black_duration:(\S+)", r.stderr.decode("utf-8", "replace")):
        found.append(tuple(float(x) for x in m.groups()))
    return found


def case_blackdetect_difference(work, cache):
    """Specification section 10, point 1: the end of the track.

    Runs that end before the last picture are reported alike. A run that
    reaches the last picture ends, for blackdetect, at the time of the last
    picture; black adds that picture's duration, and applies the
    minimum-duration rule to the real duration.
    """
    # 30 pictures per second; black on 5..9 and on the last three pictures (0.1 s).
    clip = Clip(encode(work, "tail", src_runs(176, 144, "30", [(5, 10), (27, 30)]), 30, ["-bf", "2"]))
    ts = clip.timescale
    order = sorted(range(clip.count), key=lambda i: (clip.pts[i], i))
    ticks = [clip.pts[i] for i in order]
    ticks.append(ticks[-1] + clip.dur[order[-1]])

    def near(a, b):
        return abs(a - b) < 2e-6

    theirs = blackdetect(clip.path, "0")
    want = [(ticks[5] / ts, ticks[10] / ts), (ticks[27] / ts, ticks[29] / ts)]   # the tail ends at the LAST picture
    if len(theirs) != 2 or not all(near(t[0], w[0]) and near(t[1], w[1]) for t, w in zip(theirs, want)):
        raise SetupError("ffmpeg blackdetect does not behave as section 10 describes for this version: %s" % theirs)
    code, out, err = black(["--min-duration", "0", clip.path])
    if code != 0:
        return "exit status %d: %s" % (code, err[:300])
    ours = [(float(s["start"]), float(s["end"])) for s in parse_report(out)["segments"]]
    if len(ours) != 2 or not (near(ours[0][0], theirs[0][0]) and near(ours[0][1], theirs[0][1])):
        return "the run inside the clip differs from blackdetect: %s against %s" % (ours, theirs)
    if not (near(ours[1][0], theirs[1][0]) and near(ours[1][1], ticks[30] / ts)):
        return "the run at the end is %s, expected to end at %f" % (ours[1], ticks[30] / ts)

    # With a minimum of 0.1 s the 0.1 s run at the end is reported by black and missed by blackdetect.
    theirs = blackdetect(clip.path, "0.1")
    if len(theirs) != 1:
        raise SetupError("ffmpeg blackdetect was expected to miss the run at the end with d=0.1: %s" % theirs)
    code, out, err = black(["--min-duration", "0.1", clip.path])
    if code != 0:
        return "exit status %d: %s" % (code, err[:300])
    segments = parse_report(out)["segments"]
    if [(s["start_frame"], s["end_frame"], s["duration"]) for s in segments] != [("5", "10", "0.166667"),
                                                                             ("27", "30", "0.100000")]:
        return "with a minimum of 0.1 s: %s" % json.dumps(segments)
    return None


CASES = [
    ("runs_and_minimum_duration", case_runs),
    ("all_black", case_all_black),
    ("no_black", case_no_black),
    ("presentation_order", case_presentation_order),
    ("several_idr", case_several_idr),
    ("single_idr", case_single_idr),
    ("open_gop", case_open_gop),
    ("full_range", case_full_range),
    ("limited_range_thresholds", case_limited_range_thresholds),
    ("exact_ratio", case_exact_ratio),
    ("odd_size", case_odd_size),
    ("ntsc_rate", case_ntsc_rate),
    ("variable_durations", case_variable_durations),
    ("mov_container", case_mov),
    ("second_video_track", case_second_video_track),
    ("hidden_pictures", case_hidden_pictures),
    ("late_start", case_late_start),
    ("parts_and_pauses", case_parts),
    ("fragments", case_fragments),
    ("joined_by_ffmpeg", case_joined),
    ("left_out", case_left_out),
    ("memory", case_memory),
    ("formats", case_formats),
    ("repeatable", case_repeatable),
    ("usage_errors", case_usage_errors),
    ("argument_values", case_argument_values),
    ("input_errors", case_input_errors),
    ("usage_record", case_usage_record),
    ("blackdetect_difference", case_blackdetect_difference),
]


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
    b = run(["cargo", "build", "--release", "--bin", "black"], cwd=ROOT)
    if b.returncode != 0:
        print("cannot run: building black failed\n" + b.stderr.decode("utf-8", "replace")[-3000:])
        return 2

    work = tempfile.mkdtemp(prefix="omva-black-")
    cache = {}
    passed, failed = 0, 0
    try:
        for name, case in CASES:
            if args.k not in name:
                continue
            try:
                problem = case(work, cache)
            except SetupError as e:
                print("cannot run case %s: %s" % (name, e))
                return 2
            if problem is None:
                passed += 1
                print("PASS  %s" % name)
            else:
                failed += 1
                print("FAIL  %s: %s" % (name, problem))
    finally:
        if args.keep:
            print("work directory: %s" % work)
        else:
            shutil.rmtree(work, ignore_errors=True)
    print("%d passed, %d failed" % (passed, failed))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
