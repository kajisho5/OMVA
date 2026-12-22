#!/usr/bin/env python3
"""Seeded-defect probing of the Stage 3 measurement components
(docs/stage3-detection-probe.md).

The probe plants anomalies at known places in synthetic source material,
runs silence, black and loudness on it, and counts how many of the planted
anomalies each component reports. The truth is what was planted: it comes
from the construction of the material and from the definitions in the
component specifications, never from the components themselves.

  silence   PCM WAV files written sample by sample. A report must name the
            planted run with its exact first and one-past-last frame.
  black     Raw 4:2:0 pictures written by this file and encoded with
            libx264. A report must name the planted run with its exact
            first and one-past-last picture. Because the encoding is lossy,
            every clip is decoded once with ffmpeg and each picture is
            classified again from those pixels; a clip in which that
            classification differs from the plan is a broken fixture
            ("cannot run"), not a miss.
  loudness  PCM WAV files of sine tones whose integrated loudness and true
            peak are known in closed form from ITU-R BS.1770-5. loudness
            only measures, so the probe applies a declared target, a
            tolerance and a true-peak ceiling to the measured values.

Plants are of two kinds. An in-definition plant is one the specification
says must be reported with the parameters in use. An out-of-definition
plant is something a person would call the same defect, but which the
definition with the default parameters excludes (too short, just above the
threshold, one channel only, ...). The first kind must always be reported,
the second kind never with the defaults; where a parameter brings it into
the definition, the probe runs a second time with that parameter.

Material is generated from a seeded generator (only random.Random.random(),
the method Python keeps reproducible). Fixtures are written to a temporary
directory and never committed. Requirements: cargo, and for the black part
ffmpeg built with libx264.

    python3 tests/detection/run_probe.py                 # everything
    python3 tests/detection/run_probe.py --only silence  # one component
    python3 tests/detection/run_probe.py --seed 7        # other material
    python3 tests/detection/run_probe.py --keep          # keep the work directory

Exit status: 0 every expectation held, 1 at least one expectation failed,
2 the probe could not run (missing tool, broken fixture).
"""

import argparse
import cmath
import json
import math
import os
import random
import shutil
import subprocess
import sys
import tempfile
import wave
from fractions import Fraction

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True  # keep the test directory free of __pycache__
ROOT = os.path.dirname(os.path.dirname(HERE))
BIN = os.path.join(ROOT, "target", "release")

DEFAULT_SEED = 20261218
TRIALS = {"silence": 12, "black": 8, "loudness": 20}

# The reference decode of the fixture check runs on one thread (the same
# choice as tests/black and tests/h264).
REFERENCE_THREADS = ["-threads", "1"]


class SetupError(Exception):
    pass


class Rng:
    """A seeded generator. Only random() is used: it is the one method whose
    sequence Python documents as stable across versions."""

    def __init__(self, seed):
        self._r = random.Random(int(seed))

    def unit(self):
        return self._r.random()

    def int(self, lo, hi):
        """An integer in lo..hi, both included."""
        return lo + int(self._r.random() * (hi - lo + 1))

    def real(self, lo, hi):
        return lo + (hi - lo) * self._r.random()

    def pick(self, seq):
        return seq[self.int(0, len(seq) - 1)]


def run(cmd, **kw):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, **kw)


def must(cmd, what):
    r = run(cmd)
    if r.returncode != 0:
        raise SetupError("%s failed: %s\n%s" % (what, " ".join(cmd), r.stderr.decode("utf-8", "replace")[-2000:]))
    return r


def component(name, args):
    """Run one OMVA component. No usage record is written."""
    env = dict(os.environ)
    env.pop("OMVA_USAGE_LOG", None)
    env.pop("XDG_STATE_HOME", None)
    r = run([os.path.join(BIN, name)] + args, env=env)
    return r.returncode, r.stdout.decode("utf-8", "replace"), r.stderr.decode("utf-8", "replace")


def overlaps(a, b):
    return a[0] < b[1] and b[0] < a[1]


class Row:
    """One line of the result table: a class of plants under one parameter set."""

    def __init__(self, comp, name, kind, params, expect):
        self.comp, self.name, self.kind, self.params, self.expect = comp, name, kind, params, expect
        self.planted = 0
        self.reported = 0

    def rate(self):
        return "%d/%d (%.1f%%)" % (self.reported, self.planted, 100.0 * self.reported / self.planted)


class Results:
    def __init__(self):
        self.rows = []
        self.failures = []
        self.notes = []
        self.unexpected = {}   # component -> reported items that no plant accounts for
        self.runs = {}         # component -> component runs

    def row(self, comp, name, kind, params, expect):
        for r in self.rows:
            if (r.comp, r.name, r.params) == (comp, name, params):
                return r
        r = Row(comp, name, kind, params, expect)
        self.rows.append(r)
        return r

    def fail(self, text):
        self.failures.append(text)

    def count_run(self, comp):
        self.runs[comp] = self.runs.get(comp, 0) + 1
        self.unexpected.setdefault(comp, 0)


def judge_runs(res, comp, cls, kind, label, expect, plants, expected, reported, where):
    """Common judgement for silence and black.

    plants    the planted windows, as (first, one past last)
    expected  the runs the definition says must be reported with the
              parameters in use, derived from the construction
    reported  the runs the component reported
    """
    row = res.row(comp, cls, kind, label, expect)
    exp, rep = set(expected), set(reported)
    for window in plants:
        row.planted += 1
        inside = [e for e in exp if overlaps(e, window)]
        touching = [r for r in rep if overlaps(r, window)]
        if expect == "all":
            # Reported means: exactly the runs the definition places in the window.
            if inside and set(inside) == set(touching):
                row.reported += 1
        elif touching:
            row.reported += 1
    for r in sorted(rep - exp):
        res.unexpected[comp] += 1
        res.fail("%s %s [%s] %s: reported %s, which the definition does not contain" % (comp, cls, label, where, r))
    for e in sorted(exp - rep):
        res.fail("%s %s [%s] %s: did not report %s, which the definition contains" % (comp, cls, label, where, e))


# --------------------------------------------------------------------------
# silence
# --------------------------------------------------------------------------

SIL_FORMATS = {"pcm_u8": (1, 128), "pcm_s16le": (2, 32768), "pcm_s24le": (3, 8388608), "pcm_s32le": (4, 2147483648)}
SIL_RATES = [8000, 22050, 44100, 48000, 96000]
SIL_DEFAULT_T, SIL_DEFAULT_D = "-60", "2.0"
TILE = 1024


def k_max(threshold_db, full_scale):
    """The largest integer sample magnitude that is silent: |raw| / full_scale <= 10^(T/20)."""
    x = 10.0 ** (float(threshold_db) / 20.0) * full_scale
    if abs(x - round(x)) < 1e-6:
        raise SetupError("threshold %s dB falls on a sample value at full scale %d" % (threshold_db, full_scale))
    return math.floor(x)


def min_frames(duration, rate):
    """M = ceil(D * sample_rate), exact."""
    return math.ceil(Fraction(duration) * rate)


class Wav:
    """A WAV file under construction: pieces of known content, in order."""

    def __init__(self, rng, fmt, channels, rate):
        self.rng, self.fmt, self.ch, self.rate = rng, fmt, channels, rate
        self.width, self.fs = SIL_FORMATS[fmt]
        self.pieces = []   # (kind, frames, bytes)
        self.frames = 0
        self.lo = math.ceil(0.05 * self.fs)    # the carrier never goes below 5% of full scale
        self.hi = math.floor(0.5 * self.fs)

    def _sample(self, v):
        if self.width == 1:
            return bytes([v + 128])
        return v.to_bytes(self.width, "little", signed=True)

    def _sign(self):
        return -1 if self.rng.unit() < 0.5 else 1

    def _tile(self, gen):
        b = bytearray()
        for _ in range(TILE):
            for c in range(self.ch):
                b += self._sample(gen(c))
        return bytes(b)

    def _add(self, kind, n, gen):
        tile = self._tile(gen)
        need = n * self.ch * self.width
        data = (tile * (need // len(tile) + 1))[:need]
        start = self.frames
        self.pieces.append((kind, n, data))
        self.frames += n
        return (start, start + n)

    # Pieces. kind is ("loud",), or ("max", k): every channel of every frame has |raw| <= k,
    # or ("min", k): at least one channel of every frame has |raw| >= k.
    def carrier(self, n):
        return self._add(("min", self.lo), n, lambda c: self._sign() * self.rng.int(self.lo, self.hi))

    def zero(self, n):
        return self._add(("max", 0), n, lambda c: 0)

    def below(self, n, k):
        """Noise: every sample within -k..k."""
        return self._add(("max", k), n, lambda c: self.rng.int(-k, k))

    def exactly(self, n, k):
        """Every sample has magnitude k."""
        return self._add(("exact", k), n, lambda c: self._sign() * k)

    def band(self, n, lo, hi):
        """Noise whose first channel has magnitude lo..hi in every frame; the others stay within hi."""
        return self._add(("band", lo, hi), n,
                         lambda c: self._sign() * self.rng.int(lo, hi) if c == 0 else self.rng.int(-hi, hi))

    def dc(self, n, v):
        return self._add(("exact", v), n, lambda c: v)

    def one_channel_dead(self, n):
        """Channel 0 is digital zero, the other channel carries the programme."""
        return self._add(("min", self.lo), n,
                         lambda c: 0 if c == 0 else self._sign() * self.rng.int(self.lo, self.hi))

    def write(self, path):
        with wave.open(path, "wb") as w:
            w.setnchannels(self.ch)
            w.setsampwidth(self.width)
            w.setframerate(self.rate)
            w.writeframes(b"".join(p[2] for p in self.pieces))

    def expected(self, threshold_db, duration):
        """The runs the definition reports: maximal runs of silent frames of at least M frames."""
        k = k_max(threshold_db, self.fs)
        m = min_frames(duration, self.rate)
        runs, start, pos = [], None, 0
        for kind, n, _ in self.pieces:
            if kind[0] == "max" or kind[0] == "exact":
                silent = kind[1] <= k
            elif kind[0] == "min":
                silent = False
                if kind[1] <= k:
                    raise SetupError("carrier is not above the threshold %s dB" % threshold_db)
            else:  # band
                if kind[2] <= k:
                    silent = True
                elif kind[1] > k:
                    silent = False
                else:
                    raise SetupError("a noise band straddles the threshold %s dB" % threshold_db)
            if silent and start is None:
                start = pos
            if not silent and start is not None:
                runs.append((start, pos))
                start = None
            pos += n
        if start is not None:
            runs.append((start, pos))
        return [r for r in runs if r[1] - r[0] >= m]


def sil_lead(w):
    return w.carrier(w.rng.int(w.rate // 10, w.rate // 2))


# Each class builds one file and returns its planted windows.
def sil_digital_zero(w, m):
    sil_lead(w)
    p = w.zero(w.rng.int(m, 3 * m))
    sil_lead(w)
    return [p]


def sil_below_threshold_noise(w, m):
    sil_lead(w)
    p = w.below(w.rng.int(m, 2 * m), k_max(SIL_DEFAULT_T, w.fs))
    sil_lead(w)
    return [p]


def sil_at_threshold(w, m):
    sil_lead(w)
    p = w.exactly(w.rng.int(m, 2 * m), k_max(SIL_DEFAULT_T, w.fs))
    sil_lead(w)
    return [p]


def sil_min_length(w, m):
    sil_lead(w)
    p = w.zero(m)
    sil_lead(w)
    return [p]


def sil_at_start(w, m):
    p = w.zero(w.rng.int(m, 2 * m))
    sil_lead(w)
    return [p]


def sil_at_end(w, m):
    sil_lead(w)
    return [w.zero(w.rng.int(m, 2 * m))]


def sil_split_by_one_frame(w, m):
    sil_lead(w)
    a = w.zero(w.rng.int(m, m + m // 2))
    w.carrier(1)
    b = w.zero(w.rng.int(m, m + m // 2))
    sil_lead(w)
    return [a, b]


def sil_whole_file(w, m):
    return [w.zero(w.rng.int(m, 2 * m))]


def sil_one_frame_short(w, m):
    sil_lead(w)
    p = w.zero(m - 1)
    sil_lead(w)
    return [p]


def sil_short_dropout(w, m):
    sil_lead(w)
    p = w.zero(w.rate // 2)
    sil_lead(w)
    return [p]


def sil_just_above_threshold(w, m):
    sil_lead(w)
    p = w.exactly(w.rng.int(m, 2 * m), k_max(SIL_DEFAULT_T, w.fs) + 1)
    sil_lead(w)
    return [p]


def sil_noise_floor(w, m):
    # A noise floor at about -50 dBFS: above the default threshold in every frame.
    sil_lead(w)
    p = w.band(w.rng.int(m, 2 * m), k_max(SIL_DEFAULT_T, w.fs) + 1, k_max("-50", w.fs))
    sil_lead(w)
    return [p]


def sil_dc_offset(w, m):
    # No signal, but a constant offset of 1% of full scale.
    sil_lead(w)
    p = w.dc(w.rng.int(m, 2 * m), max(1, round(0.01 * w.fs)))
    sil_lead(w)
    return [p]


def sil_click_in_silence(w, m):
    # Three seconds or so of digital zero with one loud frame in it; neither half reaches M.
    sil_lead(w)
    a = w.zero(w.rng.int(m // 2 + 1, m - 1))
    w.carrier(1)
    b = w.zero(w.rng.int(m // 2 + 1, m - 1))
    sil_lead(w)
    return [(a[0], b[1])]


def sil_one_channel_dropout(w, m):
    sil_lead(w)
    p = w.one_channel_dead(w.rng.int(m, 2 * m))
    sil_lead(w)
    return [p]


ALL_FMT = ("pcm_u8", "pcm_s16le", "pcm_s24le", "pcm_s32le")
NO_U8 = ("pcm_s16le", "pcm_s24le", "pcm_s32le")   # u8 has no non-zero sample value under -60 dBFS

# name, builder, kind, formats, channels, adjusted parameters (or None)
SILENCE_CLASSES = [
    ("digital_zero", sil_digital_zero, "in", ALL_FMT, (1, 2), None),
    ("below_threshold_noise", sil_below_threshold_noise, "in", NO_U8, (1, 2), None),
    ("at_threshold", sil_at_threshold, "in", NO_U8, (1, 2), None),
    ("min_length", sil_min_length, "in", ALL_FMT, (1, 2), None),
    ("at_start", sil_at_start, "in", ALL_FMT, (1, 2), None),
    ("at_end", sil_at_end, "in", ALL_FMT, (1, 2), None),
    ("split_by_one_frame", sil_split_by_one_frame, "in", ALL_FMT, (1, 2), None),
    ("whole_file", sil_whole_file, "in", ALL_FMT, (1, 2), None),
    ("one_frame_short", sil_one_frame_short, "out", ALL_FMT, (1, 2), ["--min-duration", "1.9"]),
    ("short_dropout_0.5s", sil_short_dropout, "out", ALL_FMT, (1, 2), ["--min-duration", "0.25"]),
    ("just_above_threshold", sil_just_above_threshold, "out", ALL_FMT, (1, 2), ["--threshold", "-40"]),
    ("noise_floor_-50dBFS", sil_noise_floor, "out", NO_U8, (1, 2), ["--threshold", "-45"]),
    ("dc_offset", sil_dc_offset, "out", ALL_FMT, (1, 2), ["--threshold", "-35"]),
    ("click_in_silence", sil_click_in_silence, "out", ALL_FMT, (1, 2), ["--min-duration", "1.0"]),
    ("one_channel_dropout", sil_one_channel_dropout, "out", ALL_FMT, (2,), None),
]


def silence_run(res, cls, kind, label, expect, w, path, plants, extra, where):
    t, d = SIL_DEFAULT_T, SIL_DEFAULT_D
    for i in range(0, len(extra), 2):
        if extra[i] == "--threshold":
            t = extra[i + 1]
        if extra[i] == "--min-duration":
            d = extra[i + 1]
    expected = w.expected(t, d)
    code, out, err = component("silence", ["--format", "json", path] + extra)
    res.count_run("silence")
    if code != 0:
        res.fail("silence %s [%s] %s: exit status %d: %s" % (cls, label, where, code, err.strip()[-300:]))
        res.row("silence", cls, kind, label, expect).planted += len(plants)
        return
    j = json.loads(out)
    if j.get("verified") is not True:
        res.fail("silence %s [%s] %s: verified is not true" % (cls, label, where))
    if j["parameters"]["min_samples"] != min_frames(d, w.rate):
        res.fail("silence %s [%s] %s: min_samples %s, the definition gives %d"
                 % (cls, label, where, j["parameters"]["min_samples"], min_frames(d, w.rate)))
    reported = [(s["start_sample"], s["end_sample"]) for s in j["segments"]]
    judge_runs(res, "silence", cls, kind, label, expect, plants, expected, reported, where)


def probe_silence(res, seed, trials, work):
    m_default = lambda rate: min_frames(SIL_DEFAULT_D, rate)
    for index, (name, build, kind, formats, channels, adjusted) in enumerate(SILENCE_CLASSES):
        rng = Rng(seed * 1000 + 100 + index)
        for trial in range(trials):
            fmt, ch, rate = rng.pick(formats), rng.pick(channels), rng.pick(SIL_RATES)
            w = Wav(rng, fmt, ch, rate)
            plants = build(w, m_default(rate))
            path = os.path.join(work, "silence-%s-%02d.wav" % (name, trial))
            w.write(path)
            where = "trial %d (%s, %d ch, %d Hz)" % (trial, fmt, ch, rate)
            if kind == "in":
                silence_run(res, name, "in-definition", "defaults", "all", w, path, plants, [], where)
            else:
                silence_run(res, name, "out-of-definition", "defaults", "none", w, path, plants, [], where)
                if adjusted:
                    silence_run(res, name, "out-of-definition", " ".join(adjusted), "all", w, path, plants,
                                adjusted, where)
            os.remove(path)
    # Material with no plant at all.
    rng = Rng(seed * 1000 + 199)
    for trial in range(trials):
        fmt, ch, rate = rng.pick(ALL_FMT), rng.pick((1, 2)), rng.pick(SIL_RATES)
        w = Wav(rng, fmt, ch, rate)
        w.carrier(rng.int(3 * rate, 6 * rate))
        path = os.path.join(work, "silence-clean-%02d.wav" % trial)
        w.write(path)
        silence_run(res, "(no plant)", "clean", "defaults", "none", w, path, [], [],
                    "trial %d (%s, %d ch, %d Hz)" % (trial, fmt, ch, rate))
        os.remove(path)


# --------------------------------------------------------------------------
# black
# --------------------------------------------------------------------------

BLK_SIZES = [(160, 120), (176, 144), (200, 150), (240, 136), (320, 180)]
BLK_RATES = [(24, 1), (25, 1), (30000, 1001), (30, 1), (50, 1)]
BLK_ENCODERS = [
    ["-bf", "0"],
    ["-bf", "2"],
    ["-bf", "3", "-x264-params", "b-pyramid=normal:b-adapt=0:scenecut=0"],
    ["-g", "10", "-keyint_min", "10", "-bf", "2", "-x264-params", "scenecut=0"],
    ["-g", "1000", "-bf", "2", "-x264-params", "scenecut=0"],
    ["-bf", "2", "-x264-params", "open-gop=1:keyint=12:min-keyint=12:scenecut=0"],
    ["-profile:v", "main", "-bf", "2"],
    ["-profile:v", "baseline"],
]
BLK_CRF = ["18", "23"]
BLK_DEFAULT_P, BLK_DEFAULT_R, BLK_DEFAULT_D = "0.10", "0.98", "2.0"
CARRIER_LO, CARRIER_HI, CARRIER_PERIOD = 100, 220, 64
LOGO_LUMA = 235
NOISE_SPAN = 12     # noisy black: luma within the black level and this much above it
GRAIN_SPAN = 64     # grainy black: luma within the black level and this much above it


def luma_threshold(p, full):
    """T = 16 + floor(p * 219) for limited range, floor(p * 255) for full range."""
    if full:
        return math.floor(Fraction(p) * 255)
    return 16 + math.floor(Fraction(p) * 219)


class Clip:
    """A clip under construction: pictures of known content, in presentation order."""

    def __init__(self, rng, size, rate, full):
        self.rng, self.w, self.h, self.rate, self.full = rng, size[0], size[1], rate, full
        self.base = 0 if full else 16      # the black level
        self.kinds = []
        self.planes = []
        half = CARRIER_PERIOD // 2
        span = CARRIER_HI - CARRIER_LO
        ramp = [CARRIER_LO + span * i // half for i in range(half)] + [CARRIER_HI - span * i // half for i in range(half)]
        self._ramp = bytes(ramp) * (self.w // CARRIER_PERIOD + 2)
        self._chroma = bytes([128]) * (2 * (self.w // 2) * (self.h // 2))

    def _noise(self, lo, hi):
        tile = bytes(self.rng.int(lo, hi) for _ in range(8192))
        return b"".join(tile[o:o + self.w] for o in (self.rng.int(0, 8192 - self.w) for _ in range(self.h)))

    def _carrier_plane(self):
        t = len(self.kinds)
        return b"".join(self._ramp[o:o + self.w] for o in ((2 * y + 3 * t) % CARRIER_PERIOD for y in range(self.h)))

    def _add(self, kind, plane):
        self.kinds.append(kind)
        self.planes.append(plane)

    def _many(self, n, make):
        start = len(self.kinds)
        for _ in range(n):
            make()
        return (start, start + n)

    # Pictures. kind is ("luma", lo, hi): every pixel has luma lo..hi,
    # or ("patch", share): black except a bright patch covering that share of the picture.
    def carrier(self, n):
        return self._many(n, lambda: self._add(("luma", CARRIER_LO, CARRIER_HI), self._carrier_plane()))

    def black(self, n):
        return self._many(n, lambda: self._add(("luma", self.base, self.base), bytes([self.base]) * (self.w * self.h)))

    def gray(self, n, level):
        return self._many(n, lambda: self._add(("luma", level, level), bytes([level]) * (self.w * self.h)))

    def noise(self, n, span):
        return self._many(n, lambda: self._add(("luma", self.base, self.base + span),
                                               self._noise(self.base, self.base + span)))

    def patch(self, n, share):
        """Black with a bright rectangle (a logo) that covers at most `share` of the picture."""
        area = int(share * self.w * self.h)
        ph = max(2, int(math.sqrt(area / 1.5)))
        pw = area // ph
        x0, y0 = self.rng.int(8, self.w - pw - 8), self.rng.int(8, self.h - ph - 8)
        row_black = bytes([self.base]) * self.w
        row_patch = row_black[:x0] + bytes([LOGO_LUMA]) * pw + row_black[x0 + pw:]
        plane = row_black * y0 + row_patch * ph + row_black * (self.h - y0 - ph)
        return self._many(n, lambda: self._add(("patch", Fraction(pw * ph, self.w * self.h)), plane))

    def dim(self, alpha):
        """One carrier picture faded towards black: luma = black + (luma - black) * alpha."""
        table = bytes(min(255, self.base + round((v - self.base) * alpha)) if v >= self.base else v for v in range(256))
        lo = self.base + round((CARRIER_LO - self.base) * alpha)
        hi = self.base + round((CARRIER_HI - self.base) * alpha)
        return self._many(1, lambda: self._add(("luma", lo, hi), self._carrier_plane().translate(table)))

    def write(self, work, name, enc, crf):
        raw = os.path.join(work, name + ".yuv")
        with open(raw, "wb") as f:
            for plane in self.planes:
                f.write(plane)
                f.write(self._chroma)
        fmt = "yuvj420p" if self.full else "yuv420p"
        path = os.path.join(work, name + ".mp4")
        cmd = (["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", fmt, "-s", "%dx%d" % (self.w, self.h),
                "-r", "%d/%d" % self.rate, "-i", raw, "-c:v", "libx264", "-pix_fmt", fmt, "-crf", crf] + enc
               + (["-color_range", "pc"] if self.full else []) + [path])
        must(cmd, "encoding " + name)
        os.remove(raw)
        self.planes = None
        return path

    def flags(self, p, r):
        """Which pictures are black by construction."""
        t = luma_threshold(p, self.full)
        out = []
        for kind in self.kinds:
            if kind[0] == "luma":
                if kind[2] <= t:
                    out.append(True)
                elif kind[1] > t:
                    out.append(False)
                elif kind[1] == self.base and kind[2] - kind[1] >= GRAIN_SPAN:
                    # Uniform grain that straddles the threshold: more than 2% of the pixels are above it.
                    above = Fraction(kind[2] - t, kind[2] - kind[1] + 1)
                    if above < Fraction(1, 4):
                        raise SetupError("grain too close to the threshold")
                    out.append(False)
                else:
                    raise SetupError("a picture straddles the luma threshold %d" % t)
            else:
                out.append(1 - kind[1] >= Fraction(r))
        return out

    def expected(self, flags, d):
        """Maximal runs of black pictures that last at least D seconds (n / rate, exact)."""
        runs, start = [], None
        for i, f in enumerate(flags + [False]):
            if f and start is None:
                start = i
            if not f and start is not None:
                runs.append((start, i))
                start = None
        fps = Fraction(self.rate[0], self.rate[1])
        return [x for x in runs if Fraction(x[1] - x[0]) / fps >= Fraction(d)]

    def check_fixture(self, work, path, flag_sets):
        """Decode the clip with ffmpeg and classify each picture from its pixels."""
        out = path + ".ref.yuv"
        # No -pix_fmt: the pictures are written as decoded, without a range conversion.
        must(["ffmpeg", "-v", "error", "-y"] + REFERENCE_THREADS + ["-i", path, "-map", "0:v:0", "-fps_mode",
              "passthrough", "-f", "rawvideo", out], "reference decode")
        data = open(out, "rb").read()
        os.remove(out)
        size = self.w * self.h + len(self._chroma)
        if len(data) != size * len(self.kinds):
            raise SetupError("%s: ffmpeg decoded %d bytes, expected %d pictures of %d bytes"
                             % (path, len(data), len(self.kinds), size))
        for (p, r), flags in flag_sets.items():
            t = luma_threshold(p, self.full)
            table = bytes(1 if v <= t else 0 for v in range(256))
            need = Fraction(r) * self.w * self.h
            for i in range(len(self.kinds)):
                count = data[i * size:i * size + self.w * self.h].translate(table).count(b"\x01")
                if (count >= need) != flags[i]:
                    raise SetupError("%s: picture %d was planted as %s for p=%s r=%s, but after encoding %d of %d "
                                     "pixels are at or below %d" % (path, i, "black" if flags[i] else "not black",
                                                                    p, r, count, self.w * self.h, t))


def n_min(rate, d=BLK_DEFAULT_D):
    """The smallest number of pictures that lasts D seconds."""
    return math.ceil(Fraction(d) * Fraction(rate[0], rate[1]))


def blk_lead(c):
    return c.carrier(c.rng.int(8, 24))


def blk_black_middle(c, n):
    blk_lead(c)
    p = c.black(c.rng.int(n, n + 30))
    blk_lead(c)
    return [p]


def blk_min_length(c, n):
    blk_lead(c)
    p = c.black(n)
    blk_lead(c)
    return [p]


def blk_at_start(c, n):
    p = c.black(c.rng.int(n, n + 30))
    blk_lead(c)
    return [p]


def blk_at_end(c, n):
    blk_lead(c)
    return [c.black(c.rng.int(n, n + 30))]


def blk_split_by_one_picture(c, n):
    blk_lead(c)
    a = c.black(c.rng.int(n, n + 10))
    c.carrier(1)
    b = c.black(c.rng.int(n, n + 10))
    blk_lead(c)
    return [a, b]


def blk_noisy_black(c, n):
    blk_lead(c)
    p = c.noise(c.rng.int(n, n + 30), NOISE_SPAN)
    blk_lead(c)
    return [p]


def blk_small_logo(c, n):
    blk_lead(c)
    p = c.patch(c.rng.int(n, n + 30), 0.005)
    blk_lead(c)
    return [p]


def blk_dim_fade(c, n):
    # A fade to black and back. The pictures at 5% are black by the definition, the ones at 40% are not.
    blk_lead(c)
    for a in (0.8, 0.6, 0.4):
        c.dim(a)
    start = len(c.kinds)
    for _ in range(3):
        c.dim(0.05)
    c.black(c.rng.int(n - 6, n + 20))
    for _ in range(3):
        c.dim(0.05)
    end = len(c.kinds)
    for a in (0.4, 0.6, 0.8):
        c.dim(a)
    blk_lead(c)
    return [(start, end)]


def blk_whole_file(c, n):
    return [c.black(c.rng.int(n, n + 30))]


def blk_one_picture_short(c, n):
    blk_lead(c)
    p = c.black(n - 1)
    blk_lead(c)
    return [p]


def blk_short_black(c, n):
    blk_lead(c)
    p = c.black(n_min(c.rate, "1.0"))
    blk_lead(c)
    return [p]


def blk_at_threshold(c, n):
    # A flat picture whose luma is exactly the threshold: black by the definition (Y <= T).
    blk_lead(c)
    p = c.gray(c.rng.int(n, n + 30), luma_threshold(BLK_DEFAULT_P, c.full))
    blk_lead(c)
    return [p]


def blk_just_above_threshold(c, n):
    blk_lead(c)
    p = c.gray(c.rng.int(n, n + 30), luma_threshold(BLK_DEFAULT_P, c.full) + 1)
    blk_lead(c)
    return [p]


def blk_dark_gray(c, n):
    blk_lead(c)
    p = c.gray(c.rng.int(n, n + 30), luma_threshold(BLK_DEFAULT_P, c.full) + 11)
    blk_lead(c)
    return [p]


def blk_big_logo(c, n):
    blk_lead(c)
    p = c.patch(c.rng.int(n, n + 30), 0.05)
    blk_lead(c)
    return [p]


def blk_grainy_black(c, n):
    blk_lead(c)
    p = c.noise(c.rng.int(n, n + 30), GRAIN_SPAN)
    blk_lead(c)
    return [p]


def blk_flash_in_black(c, n):
    one = n_min(c.rate, "1.0")
    blk_lead(c)
    a = c.black(c.rng.int(one + 1, n - 1))
    c.carrier(1)
    b = c.black(c.rng.int(one + 1, n - 1))
    blk_lead(c)
    return [(a[0], b[1])]


BLACK_CLASSES = [
    ("black_middle", blk_black_middle, "in", None),
    ("min_length", blk_min_length, "in", None),
    ("at_start", blk_at_start, "in", None),
    ("at_end", blk_at_end, "in", None),
    ("split_by_one_picture", blk_split_by_one_picture, "in", None),
    ("at_threshold", blk_at_threshold, "in", None),
    ("noisy_black", blk_noisy_black, "in", None),
    ("small_logo_0.5%", blk_small_logo, "in", None),
    ("dim_fade", blk_dim_fade, "in", None),
    ("whole_file", blk_whole_file, "in", None),
    ("one_picture_short", blk_one_picture_short, "out", ["--min-duration", "1.9"]),
    ("short_black_1s", blk_short_black, "out", ["--min-duration", "0.5"]),
    ("just_above_threshold", blk_just_above_threshold, "out", ["--pixel-threshold", "0.11"]),
    ("dark_gray", blk_dark_gray, "out", ["--pixel-threshold", "0.2"]),
    ("big_logo_5%", blk_big_logo, "out", ["--picture-ratio", "0.9"]),
    ("grainy_black", blk_grainy_black, "out", ["--pixel-threshold", "0.35"]),
    ("flash_in_black", blk_flash_in_black, "out", ["--min-duration", "1.0"]),
]


def black_params(extra):
    p, r, d = BLK_DEFAULT_P, BLK_DEFAULT_R, BLK_DEFAULT_D
    for i in range(0, len(extra), 2):
        if extra[i] == "--pixel-threshold":
            p = extra[i + 1]
        if extra[i] == "--picture-ratio":
            r = extra[i + 1]
        if extra[i] == "--min-duration":
            d = extra[i + 1]
    return p, r, d


def black_run(res, cls, kind, label, expect, c, path, plants, extra, where):
    p, r, d = black_params(extra)
    expected = c.expected(c.flags(p, r), d)
    code, out, err = component("black", ["--format", "json"] + extra + [path])
    res.count_run("black")
    if code != 0:
        res.fail("black %s [%s] %s: exit status %d: %s" % (cls, label, where, code, err.strip()[-300:]))
        res.row("black", cls, kind, label, expect).planted += len(plants)
        return
    j = json.loads(out)
    if j.get("verified") is not True:
        res.fail("black %s [%s] %s: verified is not true" % (cls, label, where))
    if j["input"]["frames"] != len(c.kinds):
        res.fail("black %s [%s] %s: %s pictures, the clip has %d" % (cls, label, where, j["input"]["frames"], len(c.kinds)))
    if j["parameters"]["luma_threshold"] != luma_threshold(p, c.full):
        res.fail("black %s [%s] %s: luma_threshold %s, the definition gives %d"
                 % (cls, label, where, j["parameters"]["luma_threshold"], luma_threshold(p, c.full)))
    reported = [(s["start_frame"], s["end_frame"]) for s in j["segments"]]
    judge_runs(res, "black", cls, kind, label, expect, plants, expected, reported, where)


def black_clip(rng):
    return Clip(rng, rng.pick(BLK_SIZES), rng.pick(BLK_RATES), rng.unit() < 1.0 / 3.0)


def probe_black(res, seed, trials, work):
    for index, (name, build, kind, adjusted) in enumerate(BLACK_CLASSES):
        rng = Rng(seed * 1000 + 200 + index)
        for trial in range(trials):
            c = black_clip(rng)
            enc, crf = rng.pick(BLK_ENCODERS), rng.pick(BLK_CRF)
            plants = build(c, n_min(c.rate))
            path = c.write(work, "black-%s-%02d" % (name, trial), enc, crf)
            sets = {(BLK_DEFAULT_P, BLK_DEFAULT_R): c.flags(BLK_DEFAULT_P, BLK_DEFAULT_R)}
            if adjusted:
                p, r, _ = black_params(adjusted)
                sets[(p, r)] = c.flags(p, r)
            c.check_fixture(work, path, sets)
            where = ("trial %d (%dx%d, %d/%d fps, %s range, crf %s, %s)"
                     % (trial, c.w, c.h, c.rate[0], c.rate[1], "full" if c.full else "limited", crf, " ".join(enc)))
            if kind == "in":
                black_run(res, name, "in-definition", "defaults", "all", c, path, plants, [], where)
            else:
                black_run(res, name, "out-of-definition", "defaults", "none", c, path, plants, [], where)
                black_run(res, name, "out-of-definition", " ".join(adjusted), "all", c, path, plants, adjusted, where)
            os.remove(path)
    rng = Rng(seed * 1000 + 299)
    for trial in range(trials):
        c = black_clip(rng)
        enc, crf = rng.pick(BLK_ENCODERS), rng.pick(BLK_CRF)
        c.carrier(rng.int(n_min(c.rate), 2 * n_min(c.rate)))
        path = c.write(work, "black-clean-%02d" % trial, enc, crf)
        c.check_fixture(work, path, {(BLK_DEFAULT_P, BLK_DEFAULT_R): c.flags(BLK_DEFAULT_P, BLK_DEFAULT_R)})
        black_run(res, "(no plant)", "clean", "defaults", "none", c, path, [], [],
                  "trial %d (%dx%d, %d/%d fps, %s)" % (trial, c.w, c.h, c.rate[0], c.rate[1], " ".join(enc)))
        os.remove(path)


# --------------------------------------------------------------------------
# loudness
# --------------------------------------------------------------------------

# The declaration the probe judges against. loudness takes such values from
# outside (loudness specification, CLI section); the tolerance is the probe's own.
TARGET_LUFS, TOLERANCE_LU, CEILING_DBTP = -23.0, 1.0, -1.0
MARGIN = 0.3            # planted programmes stay this far from the edge of the tolerance
INTEGRATED_ERROR = 0.01  # a measured integrated loudness must be this close to the closed form (the largest
                         # difference loudness specification §3.2 gives for these rates); half a step of
                         # the report is added
LOUD_RATES = [32000, 44100, 48000, 96000]
LOUD_TONES = [250, 500, 1000, 2000]     # whole numbers of cycles in every 100 ms
LOUD_FORMATS = {"pcm_s16le": (2, 32768), "pcm_s24le": (3, 8388608), "pcm_s32le": (4, 2147483648)}
QUIET_DROP = 25.0       # quiet passages are this many LU below the loud ones
PEAK_RATES = [44100, 48000, 96000]

# ITU-R BS.1770-5, Annex 1, Table 1 (stage 1) and Table 2 (stage 2), for 48 kHz.
BS1770_STAGE1 = (1.53512485958697, -2.69169618940638, 1.19839281085285, -1.69065929318241, 0.73248077421585)
BS1770_STAGE2 = (1.0, -2.0, 1.0, -1.99004745483398, 0.99007225036621)


def k_gain(freq):
    """Power gain of the K-weighting of BS.1770-5 at `freq` Hz (the response of its 48 kHz filter)."""
    z = cmath.exp(-1j * 2 * math.pi * freq / 48000.0)
    g = 1.0
    for b0, b1, b2, a1, a2 in (BS1770_STAGE1, BS1770_STAGE2):
        g *= abs((b0 + b1 * z + b2 * z * z) / (1 + a1 * z + a2 * z * z)) ** 2
    return g


def lkfs(z):
    return -0.691 + 10 * math.log10(z)


def integrated_model(slots):
    """Integrated loudness by BS.1770-5 Annex 1 for a programme given as the summed
    channel power of each 100 ms slot: 400 ms blocks, 100 ms step, both gates."""
    blocks = [sum(slots[j:j + 4]) / 4 for j in range(len(slots) - 3)]
    passed = [z for z in blocks if lkfs(z) > -70.0]
    if not passed:
        raise SetupError("programme is below the absolute gate")
    relative = lkfs(sum(passed) / len(passed)) - 10.0
    final = [z for z in passed if lkfs(z) > relative]
    return lkfs(sum(final) / len(final))


def tone_bytes(freq, rate, amp, channels, width, full_scale):
    """100 ms of a sine of peak `amp` (1.0 = full scale), every channel alike."""
    n = rate // 10
    b = bytearray()
    for i in range(n):
        v = round(amp * math.sin(2 * math.pi * freq * i / rate) * full_scale)
        b += v.to_bytes(width, "little", signed=True) * channels
    return bytes(b)


def write_wav(path, rate, channels, width, data):
    with wave.open(path, "wb") as w:
        w.setnchannels(channels)
        w.setsampwidth(width)
        w.setframerate(rate)
        w.writeframes(data)


def loudness_measure(res, cls, where, path):
    code, out, err = component("loudness", ["--format", "json", path])
    res.count_run("loudness")
    if code != 0:
        res.fail("loudness %s %s: exit status %d: %s" % (cls, where, code, err.strip()[-300:]))
        return None
    return json.loads(out)["measurement"]


def loud_programme(rng, wanted, pattern):
    """A tone programme whose integrated loudness by the closed form is `wanted` LUFS.
    pattern: True for a loud 100 ms slot, False for a quiet one."""
    fmt = rng.pick(sorted(LOUD_FORMATS))
    width, fs = LOUD_FORMATS[fmt]
    rate, ch, freq = rng.pick(LOUD_RATES), rng.pick((1, 2)), rng.pick(LOUD_TONES)
    g = k_gain(freq)
    quiet = 10 ** (-QUIET_DROP / 20)
    # Loudness of the pattern with a loud amplitude of 1, then scale: the gates move with the level.
    unit = integrated_model([ch * 0.5 * g * (1.0 if s else quiet * quiet) for s in pattern])
    amp = 10 ** ((wanted - unit) / 20)
    if amp > 0.9:
        raise SetupError("tone amplitude %f too high" % amp)
    loud = tone_bytes(freq, rate, amp, ch, width, fs)
    soft = tone_bytes(freq, rate, amp * quiet, ch, width, fs)
    data = b"".join(loud if s else soft for s in pattern)
    plain = lkfs(sum(ch * 0.5 * g * amp * amp * (1.0 if s else quiet * quiet) for s in pattern) / len(pattern))
    return (rate, ch, width, data, plain, "%s, %d ch, %d Hz, tone %d Hz, %.1f s" % (fmt, ch, rate, freq, len(pattern) / 10))


def steady(rng):
    return [True] * rng.int(40, 100)


def with_quiet_passages(rng):
    pattern = []
    for i in range(2 * rng.int(2, 3) + 1):
        pattern += [i % 2 == 0] * rng.int(15, 30)
    return pattern


# name, kind, pattern, how far from the target the planted loudness is
LOUDNESS_CLASSES = [
    ("too_loud", "in", steady, lambda rng: TOLERANCE_LU + rng.real(MARGIN, 6.0)),
    ("too_quiet", "in", steady, lambda rng: -TOLERANCE_LU - rng.real(MARGIN, 6.0)),
    ("too_loud_between_quiet_passages", "in", with_quiet_passages, lambda rng: TOLERANCE_LU + rng.real(MARGIN, 1.5)),
    ("compliant", "control", steady, lambda rng: rng.real(-TOLERANCE_LU + MARGIN, TOLERANCE_LU - MARGIN)),
    ("compliant_with_quiet_passages", "control", with_quiet_passages,
     lambda rng: rng.real(-TOLERANCE_LU + MARGIN, TOLERANCE_LU - MARGIN)),
]


def peak_tone(rng, true_peak_db, divisor, rate):
    """A sine at rate/divisor whose samples sit symmetrically around every crest, so that
    the largest sample is cos(pi/divisor) of the true peak. 50 ms raised-cosine fades at both ends."""
    fmt = rng.pick(sorted(LOUD_FORMATS))
    width, fs = LOUD_FORMATS[fmt]
    ch = rng.pick((1, 2))
    amp = 10 ** (true_peak_db / 20)
    cycle = [amp * math.cos(2 * math.pi * (i + 0.5) / divisor) for i in range(divisor)]
    if max(abs(v) for v in cycle) * fs > fs - 1:
        raise SetupError("peak tone does not fit the sample range")
    fade = (rate // 20) // divisor * divisor
    body = b"".join(round(v * fs).to_bytes(width, "little", signed=True) * ch for v in cycle)

    def faded(rising):
        b = bytearray()
        for i in range(fade):
            x = (i + 0.5) / fade
            gain = 0.5 - 0.5 * math.cos(math.pi * (x if rising else 1 - x))
            b += round(cycle[i % divisor] * gain * fs).to_bytes(width, "little", signed=True) * ch
        return bytes(b)

    seconds = rng.int(2, 4)
    data = faded(True) + body * (seconds * rate // divisor) + faded(False)
    sample_peak_db = true_peak_db + 20 * math.log10(math.cos(math.pi / divisor))
    return ch, width, data, sample_peak_db, "%s, %d ch, %d Hz, tone at rate/%d, %d s" % (fmt, ch, rate, divisor, seconds)


OVER_ROOM = {4: 2.0, 6: 1.0, 8: 0.6}   # how far over the ceiling the true peak can go while the samples stay under it

# name, kind, divisor choices, how far the true peak is from the ceiling
PEAK_CLASSES = [
    ("intersample_over", "in", (4, 6, 8), lambda rng, d: rng.real(0.5, OVER_ROOM[d])),
    ("peak_compliant", "control", (4, 6, 8), lambda rng, d: -rng.real(0.5, 3.0)),
    ("marginal_intersample_over", "measured", (4,), lambda rng, d: rng.real(0.02, 0.15)),
    ("marginal_under", "measured-control", (4,), lambda rng, d: -rng.real(0.02, 0.15)),
]


def stats(values):
    return "min %+.3f, mean %+.3f, max %+.3f" % (min(values), sum(values) / len(values), max(values))


def probe_loudness(res, seed, trials, work):
    # The closed form rests on the Recommendation's own numbers: check them before use.
    anchor = 10 * math.log10(k_gain(997.0))
    if abs(anchor - 0.691) > 0.001:
        raise SetupError("K-weighting gain at 997 Hz is %.4f dB, BS.1770-5 says the constant -0.691 cancels it" % anchor)
    if abs(lkfs(0.5 * k_gain(997.0)) - (-3.01)) > 0.005:
        raise SetupError("a full-scale 997 Hz sine does not come out at -3.01 LKFS in the closed form")

    errors = []
    for index, (name, kind, make_pattern, offset) in enumerate(LOUDNESS_CLASSES):
        rng = Rng(seed * 1000 + 300 + index)
        label = "target %.1f LUFS ± %.1f LU" % (TARGET_LUFS, TOLERANCE_LU)
        row = res.row("loudness", name, {"in": "in-definition", "control": "compliant"}[kind], label,
                      "all" if kind == "in" else "none")
        plain_offsets = []
        for trial in range(trials):
            wanted = TARGET_LUFS + offset(rng)
            rate, ch, width, data, plain, what = loud_programme(rng, wanted, make_pattern(rng))
            path = os.path.join(work, "loudness-%s-%02d.wav" % (name, trial))
            write_wav(path, rate, ch, width, data)
            where = "trial %d (%s, planted %.2f LUFS)" % (trial, what, wanted)
            m = loudness_measure(res, name, where, path)
            os.remove(path)
            row.planted += 1
            if m is None:
                continue
            got = m["integrated_lufs"]
            if got is None:
                res.fail("loudness %s %s: no integrated loudness" % (name, where))
                continue
            errors.append(got - wanted)
            plain_offsets.append(plain - TARGET_LUFS)
            if abs(got - wanted) > INTEGRATED_ERROR + 0.005:
                res.fail("loudness %s %s: measured %.2f LUFS, the closed form gives %.2f" % (name, where, got, wanted))
            flagged = abs(got - TARGET_LUFS) > TOLERANCE_LU
            if flagged:
                row.reported += 1
            if flagged != (kind == "in"):
                if kind != "in":
                    res.unexpected["loudness"] += 1
                res.fail("loudness %s %s: measured %.2f LUFS, %s" % (name, where, got,
                         "not judged out of tolerance" if kind == "in" else "judged out of tolerance"))
        if make_pattern is with_quiet_passages and plain_offsets:
            res.notes.append("loudness %s: without gating the same programmes would read %s LU from the target"
                             % (name, stats(plain_offsets)))
    if errors:
        res.notes.append("loudness: integrated, measured minus closed form over %d programmes: %s LU"
                         % (len(errors), stats(errors)))

    peak_errors = {}
    for index, (name, kind, divisors, offset) in enumerate(PEAK_CLASSES):
        rng = Rng(seed * 1000 + 350 + index)
        label = "ceiling %.1f dBTP" % CEILING_DBTP
        row = res.row("loudness", name,
                      {"in": "in-definition", "control": "compliant", "measured": "marginal",
                       "measured-control": "marginal, compliant"}[kind],
                      label, {"in": "all", "control": "none"}.get(kind, "measured"))
        sample_over = 0
        for trial in range(trials):
            d, rate = rng.pick(divisors), rng.pick(PEAK_RATES)
            wanted = CEILING_DBTP + offset(rng, d)
            ch, width, data, sample_db, what = peak_tone(rng, wanted, d, rate)
            path = os.path.join(work, "loudness-%s-%02d.wav" % (name, trial))
            write_wav(path, rate, ch, width, data)
            where = "trial %d (%s, planted %.3f dBTP)" % (trial, what, wanted)
            m = loudness_measure(res, name, where, path)
            os.remove(path)
            row.planted += 1
            if m is None:
                continue
            got = m["true_peak_dbtp"]
            peak_errors.setdefault(d, []).append(got - wanted)
            if m["sample_peak_dbfs"] > CEILING_DBTP:
                sample_over += 1
            flagged = got > CEILING_DBTP
            if flagged:
                row.reported += 1
            if kind == "in" and not flagged:
                res.fail("loudness %s %s: measured %.2f dBTP, not judged over the ceiling" % (name, where, got))
            if kind == "control" and flagged:
                res.unexpected["loudness"] += 1
                res.fail("loudness %s %s: measured %.2f dBTP, judged over the ceiling" % (name, where, got))
        if kind == "in":
            res.notes.append("loudness %s: the largest sample was over the ceiling in %d of %d programmes"
                             % (name, sample_over, row.planted))
    for d in sorted(peak_errors):
        bound = 20 * math.log10(math.cos(math.pi / (4 * d)))
        res.notes.append("loudness: true peak at rate/%d, measured minus planted over %d programmes: %s dB "
                         "(BS.1770-5 gives %.3f dB as the largest under-read of 4x oversampling at this frequency)"
                         % (d, len(peak_errors[d]), stats(peak_errors[d]), bound))


# --------------------------------------------------------------------------
# Report
# --------------------------------------------------------------------------

EXPECT_TEXT = {"all": "all", "none": "none", "measured": "(measured)"}


def report(res, seed, versions):
    print("seed %d; %s" % (seed, "; ".join(versions)))
    for comp in ("silence", "black", "loudness"):
        rows = [r for r in res.rows if r.comp == comp]
        if not rows:
            continue
        print()
        print("### %s" % comp)
        print()
        print("| Class | Kind | Parameters | Planted | Reported | Expected |")
        print("|---|---|---|---|---|---|")
        for r in rows:
            if r.planted == 0:
                continue
            print("| %s | %s | %s | %d | %s | %s |" % (r.name, r.kind, r.params, r.planted, r.rate(), EXPECT_TEXT[r.expect]))
        print()
        for kind, expect, text in (("in-definition", "all", "in-definition plants reported"),
                                   ("out-of-definition", "none", "out-of-definition plants reported with the defaults"),
                                   ("out-of-definition", "all", "out-of-definition plants reported with the adjusted parameter"),
                                   ("compliant", "none", "compliant programmes judged as anomalies")):
            sel = [r for r in rows if r.kind == kind and r.expect == expect and r.planted]
            if sel:
                p, q = sum(r.planted for r in sel), sum(r.reported for r in sel)
                print("- %s: %d/%d (%.1f%%)" % (text, q, p, 100.0 * q / p))
        print("- component runs: %d; reported items that no plant accounts for: %d"
              % (res.runs.get(comp, 0), res.unexpected.get(comp, 0)))
    if res.notes:
        print()
        for n in res.notes:
            print("- " + n)
    print()
    if res.failures:
        print("%d expectation(s) failed:" % len(res.failures))
        for f in res.failures:
            print("  FAIL  " + f)
    else:
        print("every expectation held")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=DEFAULT_SEED, help="seed of the generated material")
    ap.add_argument("--only", choices=("silence", "black", "loudness"), help="probe one component")
    ap.add_argument("--keep", action="store_true", help="keep the work directory")
    args = ap.parse_args()

    parts = [args.only] if args.only else ["silence", "black", "loudness"]
    if shutil.which("cargo") is None:
        print("cannot run: cargo not found")
        return 2
    versions = ["python %s" % sys.version.split()[0]]
    if "black" in parts:
        for tool in ("ffmpeg", "ffprobe"):
            if shutil.which(tool) is None:
                print("cannot run: %s not found" % tool)
                return 2
        if "libx264" not in run(["ffmpeg", "-hide_banner", "-encoders"]).stdout.decode("utf-8", "replace"):
            print("cannot run: this ffmpeg has no libx264 encoder")
            return 2
        first = run(["ffmpeg", "-version"]).stdout.decode("utf-8", "replace").splitlines()[0]
        versions.append(" ".join(first.split()[:3]))
    build = ["cargo", "build", "--release"]
    for p in parts:
        build += ["--bin", p]
    b = run(build, cwd=ROOT)
    if b.returncode != 0:
        print("cannot run: building failed\n" + b.stderr.decode("utf-8", "replace")[-3000:])
        return 2

    work = tempfile.mkdtemp(prefix="omva-detection-")
    res = Results()
    try:
        if "silence" in parts:
            probe_silence(res, args.seed, TRIALS["silence"], work)
        if "black" in parts:
            probe_black(res, args.seed, TRIALS["black"], work)
        if "loudness" in parts:
            probe_loudness(res, args.seed, TRIALS["loudness"], work)
    except SetupError as e:
        print("cannot run: %s" % e)
        return 2
    finally:
        if args.keep:
            print("work directory: %s" % work)
        else:
            shutil.rmtree(work, ignore_errors=True)
    report(res, args.seed, versions)
    return 1 if res.failures else 0


if __name__ == "__main__":
    sys.exit(main())
