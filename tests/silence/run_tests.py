#!/usr/bin/env python3
"""Silence v0.1 acceptance tests. Run from anywhere; paths are absolute.

Generates WAV fixtures with exact sample-level content (Python wave
module) plus a few via ffmpeg, runs the `silence` binary, and checks:
(a) segment boundaries against the known ground truth in samples,
(b) agreement with ffmpeg's silencedetect (count and approximate
    position),
(c) boundary cases (all silence, no silence, head/tail silence,
    below-minimum runs, threshold behaviour),
(d) the structured-error surface.
"""
import json
import math
import os
import re
import struct
import subprocess
import sys
import tempfile
import wave

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SIL = os.path.join(ROOT, "target/release/silence")
SAMPLES = os.path.join(ROOT, "tests/samples")
FAILURES = []
DIFFS = []


def run(cmd, timeout=300, env=None):
    e = dict(os.environ)
    if env:
        e.update(env)
    return subprocess.run(cmd, capture_output=True, text=True,
                          timeout=timeout, env=e)


def check(name, cond, detail=""):
    status = "OK " if cond else "FAIL"
    print(f"[{status}] {name} {detail}")
    if not cond:
        FAILURES.append(name)


def write_wav(path, segments, sr=48000, channels=2, sampwidth=2):
    """segments: list of (kind, n_frames). kind: 'tone' (0.25-amp 1 kHz
    cosine, phase restarting at its peak in every segment so boundary
    frames are never near the threshold), 'zero', or ('const',
    int_value) for a constant s16 value."""
    frames = []
    n = 0
    for kind, dur in segments:
        for i in range(dur):
            if kind == "tone":
                v = int(0.25 * 32767 *
                        math.cos(2 * math.pi * 1000 * i / sr))
            elif kind == "zero":
                v = 0
            elif isinstance(kind, tuple) and kind[0] == "const":
                v = kind[1]
            else:
                raise ValueError(kind)
            if sampwidth == 2:
                frames.append(struct.pack("<h", v) * channels)
            elif sampwidth == 3:
                b = (v << 8).to_bytes(3, "little", signed=True)
                frames.append(b * channels)
            elif sampwidth == 4:
                frames.append(struct.pack("<i", v << 16) * channels)
            else:
                raise ValueError(sampwidth)
        n += dur
    w = wave.open(path, "wb")
    w.setnchannels(channels)
    w.setsampwidth(sampwidth)
    w.setframerate(sr)
    w.writeframes(b"".join(frames))
    w.close()
    return path


def detect(path, *extra):
    return run([SIL] + list(extra) + [path])


def ffmpeg_silencedetect(path, noise=None, duration=None):
    af = "silencedetect"
    opts = []
    if noise is not None:
        opts.append(f"noise={noise}")
    if duration is not None:
        opts.append(f"d={duration}")
    if opts:
        af += "=" + ":".join(opts)
    r = run(["ffmpeg", "-v", "info", "-i", path, "-af", af,
             "-f", "null", "-"])
    starts = [float(x) for x in
              re.findall(r"silence_start: ([\d.]+)", r.stderr)]
    ends = [float(x) for x in
            re.findall(r"silence_end: ([\d.]+)", r.stderr)]
    return list(zip(starts, ends))


def expect_segments(name, path, truth, *extra):
    """truth: list of (start_sample, end_sample)."""
    r = detect(path, *extra)
    check(f"{name}: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return None
    rep = json.loads(r.stdout)
    got = [(s["start_sample"], s["end_sample"]) for s in rep["segments"]]
    check(f"{name}: segments match truth", got == truth,
          f"got={got} truth={truth}")
    check(f"{name}: verified", rep.get("verified") is True)
    names = {c["name"] for c in rep["checks"]}
    check(f"{name}: checks present",
          {"sample_count", "segments_rescan",
           "segments_consistency"} <= names, ",".join(sorted(names)))
    check(f"{name}: all checks ok",
          all(c["ok"] for c in rep["checks"]))
    return rep


def cross_ffmpeg(name, path, our_rep, noise=None, duration=None,
                 tol=0.002):
    ff = ffmpeg_silencedetect(path, noise=noise, duration=duration)
    ours = [(s["start"], s["end"]) for s in our_rep["segments"]]
    check(f"{name}: ffmpeg segment count agrees",
          len(ff) == len(ours), f"ffmpeg={ff} ours={ours}")
    for (fs, fe), (os_, oe) in zip(ff, ours):
        ds = abs(fs - os_)
        de = abs(fe - oe)
        DIFFS.append((name, ds, de))
        check(f"{name}: ffmpeg start within {tol}s", ds <= tol,
              f"ds={ds:.6f}")
        check(f"{name}: ffmpeg end within {tol}s", de <= tol,
              f"de={de:.6f}")


def expect_error(name, args, code, exit_code=1):
    r = run([SIL] + args)
    ok = r.returncode == exit_code
    detail = r.stderr.strip()[:160]
    if ok and exit_code == 1:
        try:
            err = json.loads(r.stderr)
            ok = err["error"]["code"] == code
            detail = f"{err['error']['category']}/{err['error']['code']}"
        except Exception:
            ok = False
    check(f"error {name}", ok, detail)


def main():
    tmp = tempfile.mkdtemp(prefix="silence-tests-")
    print(f"fixtures in {tmp}")

    # ---- fixtures with known ground truth (48 kHz stereo s16) ----
    mid = write_wav(os.path.join(tmp, "mid.wav"),
                    [("tone", 48000), ("zero", 120000), ("tone", 72000)])
    head = write_wav(os.path.join(tmp, "head.wav"),
                     [("zero", 96000), ("tone", 96000)])
    tail = write_wav(os.path.join(tmp, "tail.wav"),
                     [("tone", 96000), ("zero", 144000)])
    allsil = write_wav(os.path.join(tmp, "all.wav"), [("zero", 144000)])
    nosil = write_wav(os.path.join(tmp, "none.wav"), [("tone", 144000)])
    short = write_wav(os.path.join(tmp, "short.wav"),
                      [("tone", 48000), ("zero", 24000), ("tone", 48000)])
    two = write_wav(os.path.join(tmp, "two.wav"),
                    [("tone", 24000), ("zero", 96000), ("tone", 24000),
                     ("zero", 96000), ("tone", 24000)])
    # constant 16/32768 = 0.000488 amplitude: below the -60 dB threshold
    tiny = write_wav(os.path.join(tmp, "tiny.wav"),
                     [(("const", 16), 144000), ("tone", 48000)])
    mono = write_wav(os.path.join(tmp, "mono.wav"),
                     [("tone", 48000), ("zero", 120000), ("tone", 48000)],
                     channels=1)
    s24 = write_wav(os.path.join(tmp, "s24.wav"),
                    [("tone", 48000), ("zero", 120000), ("tone", 48000)],
                    sampwidth=3)
    sr44 = write_wav(os.path.join(tmp, "sr44.wav"),
                     [("tone", 44100), ("zero", 88200), ("tone", 44100)],
                     sr=44100)

    # ---- (a) ground truth, default parameters ----
    rep = expect_segments("mid defaults", mid, [(48000, 168000)])
    if rep:
        seg = rep["segments"][0]
        check("mid: seconds fields",
              seg["start"] == 1.0 and seg["end"] == 3.5
              and seg["duration"] == 2.5,
              f"{seg['start']} {seg['end']} {seg['duration']}")
        check("mid: segment peak null (digital silence)",
              seg["peak_dbfs"] is None)
        check("mid: input fields",
              rep["input"]["samples"] == 240000
              and rep["input"]["sample_rate"] == 48000
              and rep["input"]["channels"] == 2
              and rep["input"]["codec"] == "pcm_s16le")
        pk = rep["input"]["sample_peak_dbfs"]
        check("mid: input peak ~ -12.04 dBFS",
              pk is not None and abs(pk - (-12.04)) <= 0.02, f"peak={pk}")
        check("mid: parameters echo",
              rep["parameters"]["threshold_db"] == -60.0
              and rep["parameters"]["min_samples"] == 96000
              and abs(rep["parameters"]["threshold_amplitude"]
                      - 0.001) < 1e-9)
        check("mid: summary",
              rep["summary"]["segment_count"] == 1
              and rep["summary"]["total_silent_samples"] == 120000
              and rep["summary"]["total_silent_duration"] == 2.5
              and rep["summary"]["silent_ratio"] == 0.5)
        cross_ffmpeg("mid", mid, rep)

    rep = expect_segments("head defaults", head, [(0, 96000)])
    if rep:
        cross_ffmpeg("head", head, rep)
    rep = expect_segments("tail defaults", tail, [(96000, 240000)])
    if rep:
        cross_ffmpeg("tail", tail, rep)
    rep = expect_segments("all-silence", allsil, [(0, 144000)])
    if rep:
        check("all-silence: input peak null",
              rep["input"]["sample_peak_dbfs"] is None)
        check("all-silence: ratio 1.0",
              rep["summary"]["silent_ratio"] == 1.0)
        cross_ffmpeg("all-silence", allsil, rep)
    rep = expect_segments("no-silence", nosil, [])
    if rep:
        check("no-silence: summary zeros",
              rep["summary"]["segment_count"] == 0
              and rep["summary"]["total_silent_samples"] == 0)
        cross_ffmpeg("no-silence", nosil, rep)

    rep = expect_segments("two segments", two,
                          [(24000, 120000), (144000, 240000)])
    if rep:
        check("two: total silent", rep["summary"]["total_silent_samples"]
              == 192000)

    # ---- (c) minimum duration behaviour ----
    expect_segments("short below default min", short, [])
    rep = expect_segments("short with d=0.4", short, [(48000, 72000)],
                          "--min-duration", "0.4")
    if rep:
        cross_ffmpeg("short d=0.4", short, rep, duration=0.4)
    expect_segments("short with d=0.5 (exact boundary)", short,
                    [(48000, 72000)], "--min-duration", "0.5")
    expect_segments("short with d=0.6", short, [], "--min-duration", "0.6")

    # 1.1 * 48000 is above 52800 in numbers of 64 bits.
    exact = os.path.join(tmp, "exact.wav")
    write_wav(exact, [("tone", 48000), ("zero", 52800), ("tone", 48000)])
    expect_segments("silence of exactly 1.1 s with d=1.1", exact, [(48000, 100800)], "--min-duration", "1.1")
    expect_segments("silence of 1.1 s with d=1.10001", exact, [], "--min-duration", "1.10001")

    # ---- (c) threshold behaviour ----
    rep = expect_segments("tiny below threshold", tiny, [(0, 144000)])
    if rep:
        seg = rep["segments"][0]
        check("tiny: segment peak ~ -66.22 dBFS",
              seg["peak_dbfs"] is not None
              and abs(seg["peak_dbfs"] - (-66.22)) <= 0.02,
              f"peak={seg['peak_dbfs']}")
    expect_segments("tiny above stricter threshold", tiny, [],
                    "--threshold", "-70")
    expect_segments("tiny with dB suffix", tiny, [(0, 144000)],
                    "--threshold", "-60dB")
    rep = expect_segments("mid threshold -40dB", mid, [(48000, 168000)],
                          "--threshold", "-40dB")
    if rep:
        cross_ffmpeg("mid -40dB", mid, rep, noise=0.01)

    # ---- other input shapes ----
    expect_segments("mono", mono, [(48000, 168000)])
    expect_segments("24-bit", s24, [(48000, 168000)])
    rep = expect_segments("44.1kHz", sr44, [(44100, 132300)])
    if rep:
        check("44.1kHz: min_samples = 88200",
              rep["parameters"]["min_samples"] == 88200)

    # decode-produced WAV (interface with decode)
    dec_out = os.path.join(tmp, "decoded.wav")
    r = run([os.path.join(ROOT, "target/release/decode"),
             os.path.join(SAMPLES, "sample.mp4"), "--output", dec_out])
    check("decode sample.mp4 exit 0", r.returncode == 0,
          r.stderr.strip()[:160])
    if r.returncode == 0:
        r = detect(dec_out)
        check("decode-output: silence exit 0", r.returncode == 0,
              r.stderr.strip()[:160])
        if r.returncode == 0:
            rep = json.loads(r.stdout)
            check("decode-output: verified", rep.get("verified") is True)

    # ---- report formats ----
    r = run([SIL, "--format", "xml", mid])
    check("xml: exit 0", r.returncode == 0, r.stderr.strip()[:160])
    if r.returncode == 0:
        check("xml: root element", "<silence" in r.stdout)
        check("xml: segment element", "<segment" in r.stdout)
        check("xml: start_sample attr", 'start_sample="48000"' in r.stdout)
    r = run([SIL, "--format", "csv", mid])
    check("csv: exit 0", r.returncode == 0, r.stderr.strip()[:160])
    if r.returncode == 0:
        rows = [ln.split(",")[0] for ln in r.stdout.strip().split("\n")]
        check("csv: row order",
              rows == ["omva", "input", "parameters", "segment", "summary",
                       "check", "check", "check", "verified"],
              ",".join(rows))

    # ---- telemetry hook ----
    log = os.path.join(tmp, "usage.jsonl")
    r = run([SIL, mid], env={"OMVA_USAGE_LOG": log})
    check("telemetry: run ok", r.returncode == 0)
    if os.path.exists(log):
        lines = open(log).read().strip().split("\n")
        rec = json.loads(lines[-1])
        check("telemetry: tool recorded", rec.get("tool") == "silence",
              lines[-1][:120])
        check("telemetry: no paths in record", mid not in lines[-1])
    else:
        check("telemetry: log written", False, "no log file")

    # ---- (d) error surface ----
    expect_error("file-not-found",
                 [os.path.join(tmp, "nope.wav")], "file_not_found")
    expect_error("decode-required-mp4",
                 [os.path.join(SAMPLES, "sample.mp4")], "decode_required")
    expect_error("decode-required-mp3",
                 [os.path.join(SAMPLES, "sample.mp3")], "decode_required")
    expect_error("not-media",
                 [os.path.join(SAMPLES, "notmedia.txt")],
                 "unsupported_format")
    # float WAV -> unsupported_format
    floatwav = os.path.join(tmp, "float.wav")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", mid,
             "-c:a", "pcm_f32le", floatwav])
    assert r.returncode == 0, r.stderr
    expect_error("float-wav", [floatwav], "unsupported_format")
    # 6 channels -> unsupported_format
    ch6 = os.path.join(tmp, "ch6.wav")
    r = run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i",
             "sine=frequency=1000:sample_rate=48000:duration=2",
             "-ac", "6", "-c:a", "pcm_s16le", ch6])
    assert r.returncode == 0, r.stderr
    expect_error("six-channels", [ch6], "unsupported_format")
    # truncated WAV
    raw = open(mid, "rb").read()
    trunc = os.path.join(tmp, "trunc.wav")
    open(trunc, "wb").write(raw[:len(raw) // 2])
    expect_error("truncated", [trunc], "truncated")
    # what the error is about, for programs
    r = run([SIL, trunc])
    details = json.loads(r.stderr)["error"].get("details", {})
    check("truncated: details name the chunk and its sizes",
          details.get("chunk") == "data"
          and details["stated_bytes"] > details["present_bytes"], r.stderr[:200])
    flac = os.path.join(tmp, "other.flac")
    open(flac, "wb").write(b"fLaC" + bytes(60))
    expect_error("flac", [flac], "decode_required")
    other = os.path.join(tmp, "other.wv")
    open(other, "wb").write(b"wvpk" + bytes(60))
    expect_error("other-format", [other], "unsupported_format")
    r = run([SIL, other])
    check("other-format: details name the format",
          json.loads(r.stderr)["error"].get("details") == {"format": "wavpack"},
          r.stderr[:200])
    # a WAV without the chunk that holds the samples
    nodata = os.path.join(tmp, "nodata.wav")
    open(nodata, "wb").write(b"RIFF" + struct.pack("<I", 28) + b"WAVEfmt "
                             + struct.pack("<IHHIIHH", 16, 1, 1, 48000, 96000, 2, 16))
    expect_error("no-data-chunk", [nodata], "missing_required_box")
    # invalid parameters
    expect_error("threshold-not-numeric",
                 ["--threshold", "abc", mid], "invalid_range")
    expect_error("threshold-positive",
                 ["--threshold", "3", mid], "invalid_range")
    expect_error("min-duration-negative",
                 ["--min-duration", "-1", mid], "invalid_range")
    expect_error("min-duration-not-numeric",
                 ["--min-duration", "x", mid], "invalid_range")
    # usage errors -> exit 2
    r = run([SIL])
    check("usage: no args exit 2", r.returncode == 2)
    r = run([SIL, "--format", "yaml", mid])
    check("usage: bad format exit 2", r.returncode == 2)
    r = run([SIL, "--bogus", mid])
    check("usage: unknown option exit 2", r.returncode == 2)
    r = run([SIL, mid, mid])
    check("usage: two inputs exit 2", r.returncode == 2)

    print()
    print("== ffmpeg silencedetect position differences (seconds) ==")
    for name, ds, de in DIFFS:
        print(f"  {name}: dStart={ds:.6f} dEnd={de:.6f}")
    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        sys.exit(1)
    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
