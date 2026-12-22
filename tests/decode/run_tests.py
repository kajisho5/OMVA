#!/usr/bin/env python3
"""Decode v1 acceptance tests. Run from anywhere; paths are absolute.

Generates known-signal AAC fixtures with ffmpeg, decodes them with the
`decode` binary and with ffmpeg, and compares the PCM: channel count,
sample rate and sample count must match exactly; per-sample error is
reported and must stay within the stated tolerance (deterministic
fixtures: max <= 64 LSB, RMS <= 2 LSB; PNS-bearing fixtures are compared
by per-frame RMS energy instead, because PNS noise is not reproducible
sample-by-sample by design).
"""
import json
import math
import os
import struct
import subprocess
import sys
import tempfile
import wave

ROOT = "/home/hatch/workspace/probe-tool"
DEC = os.path.join(ROOT, "target/release/decode")
SAMPLES = os.path.join(ROOT, "tests/samples")
FAILURES = []


def run(cmd, timeout=300):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)


def check(name, cond, detail=""):
    status = "OK " if cond else "FAIL"
    print(f"[{status}] {name} {detail}")
    if not cond:
        FAILURES.append(name)


def read_wav(path):
    w = wave.open(path)
    n = w.getnframes()
    ch = w.getnchannels()
    rate = w.getframerate()
    data = struct.unpack(f"<{n * ch}h", w.readframes(n))
    return ch, rate, data


def gen_fixture(tmp, name, lavfi, extra, ac):
    src = os.path.join(tmp, name + ".m4a")
    cmd = ["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", lavfi,
           "-ac", str(ac), "-c:a", "aac"] + extra + [src]
    r = run(cmd)
    assert r.returncode == 0, (name, r.stderr)
    ref = os.path.join(tmp, name + "_ref.wav")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", src,
             "-c:a", "pcm_s16le", ref])
    assert r.returncode == 0, (name, r.stderr)
    return src, ref


def gen_mp3_fixture(tmp, name, lavfi, extra, ac):
    src = os.path.join(tmp, name + ".mp3")
    cmd = ["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", lavfi,
           "-ac", str(ac), "-c:a", "libmp3lame"] + extra + [src]
    r = run(cmd)
    assert r.returncode == 0, (name, r.stderr)
    ref = os.path.join(tmp, name + "_ref.wav")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", src,
             "-c:a", "pcm_s16le", ref])
    assert r.returncode == 0, (name, r.stderr)
    return src, ref


def compare(name, src, ref, max_lsb=64, rms_lsb=2.0):
    out = src + ".ours.wav"
    r = run([DEC, src, "--output", out])
    check(f"{name}: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return
    rep = json.loads(r.stdout)
    check(f"{name}: verified flag", rep.get("verified") is True)
    check(f"{name}: every written sample compared", rep["checks"][-1] == {
        "name": "mismatched_samples", "expected": "0", "actual": "0", "ok": True},
        json.dumps(rep["checks"][-1]))
    c1, s1, a = read_wav(ref)
    c2, s2, b = read_wav(out)
    check(f"{name}: channels/rate/count exact",
          (c1, s1, len(a)) == (c2, s2, len(b)),
          f"ref=({c1},{s1},{len(a)}) ours=({c2},{s2},{len(b)})")
    if len(a) != len(b):
        return
    errs = [abs(x - y) for x, y in zip(a, b)]
    mx = max(errs)
    rms = math.sqrt(sum(e * e for e in errs) / len(errs))
    print(f"       {name}: max_abs_err={mx} LSB rms_err={rms:.3f} LSB "
          f"peak_abs={rep['decode']['peak_abs']:.6f} rms={rep['decode']['rms']:.6f}")
    check(f"{name}: max err <= {max_lsb} LSB", mx <= max_lsb, f"max={mx}")
    check(f"{name}: rms err <= {rms_lsb} LSB", rms <= rms_lsb, f"rms={rms:.3f}")


def compare_energy(name, src, ref):
    """PNS-bearing fixture: compare per-frame RMS energy instead of samples."""
    out = src + ".ours.wav"
    r = run([DEC, src, "--output", out])
    check(f"{name}: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return
    c1, s1, a = read_wav(ref)
    c2, s2, b = read_wav(out)
    check(f"{name}: channels/rate/count exact",
          (c1, s1, len(a)) == (c2, s2, len(b)))
    frame = 1024 * c1
    worst = 0.0
    for f in range(len(a) // frame):
        ra = a[f * frame:(f + 1) * frame]
        rb = b[f * frame:(f + 1) * frame]
        ea = math.sqrt(sum(x * x for x in ra) / len(ra))
        eb = math.sqrt(sum(x * x for x in rb) / len(rb))
        if ea > 0:
            worst = max(worst, abs(ea - eb) / ea)
    print(f"       {name}: worst per-frame RMS rel.diff = {worst:.4f}")
    check(f"{name}: frame RMS within 5%", worst <= 0.05, f"worst={worst:.4f}")


def expect_error(name, args, code, out_path):
    if out_path and os.path.exists(out_path):
        os.remove(out_path)
    r = run([DEC] + args)
    ok = r.returncode == 1
    detail = r.stderr.strip()[:160]
    if ok:
        try:
            err = json.loads(r.stderr)
            ok = err["error"]["code"] == code
            detail = f"{err['error']['category']}/{err['error']['code']}"
        except Exception:
            ok = False
    check(f"error {name}", ok, detail)
    if out_path:
        check(f"error {name}: no output left", not os.path.exists(out_path))


def main():
    tmp = tempfile.mkdtemp(prefix="decode-tests-")
    sine = "sine=frequency=440:sample_rate=44100:duration=1,volume=0.5"

    # Deterministic fixtures (tools disabled or deterministic tools only).
    src, ref = gen_fixture(tmp, "sine_off", sine,
                           ["-aac_pns", "0", "-aac_tns", "0",
                            "-aac_is", "0", "-aac_ms", "0"], 1)
    compare("sine-tools-off-mono", src, ref)

    src, ref = gen_fixture(tmp, "sine_tns", sine,
                           ["-aac_pns", "0", "-aac_tns", "1"], 1)
    compare("sine-tns-mono", src, ref)

    src, ref = gen_fixture(tmp, "sine_st", sine, [], 2)
    compare("sine-default-stereo", src, ref)

    src, ref = gen_fixture(
        tmp, "noise_np",
        "anoisesrc=d=1:c=white:a=0.5:sample_rate=44100",
        ["-aac_pns", "0"], 1)
    compare("noise-nopns-mono", src, ref)

    src, ref = gen_fixture(
        tmp, "clicks_np",
        "aevalsrc=0.9*eq(mod(n\\,1024)\\,0):s=44100:d=1",
        ["-aac_pns", "0"], 1)
    compare("clicks-nopns-mono", src, ref)

    src, ref = gen_fixture(
        tmp, "sine48",
        "sine=frequency=1000:sample_rate=48000:duration=1,volume=0.5",
        [], 2)
    compare("sine-48k-stereo", src, ref, max_lsb=128)

    src, ref = gen_fixture(
        tmp, "sine32",
        "sine=frequency=880:sample_rate=32000:duration=1,volume=0.5",
        [], 1)
    compare("sine-32k-mono", src, ref, max_lsb=128)

    # PNS-bearing fixture: energy comparison.
    src, ref = gen_fixture(
        tmp, "hf_pns",
        "sine=frequency=16000:sample_rate=44100:duration=1,volume=0.9",
        ["-b:a", "32k"], 1)
    compare_energy("hf-pns-energy", src, ref)

    # Existing project fixtures.
    sample_mp4 = os.path.join(SAMPLES, "sample.mp4")
    ref = os.path.join(tmp, "sample_ref.wav")
    run(["ffmpeg", "-y", "-v", "error", "-i", sample_mp4, "-map", "0:a:0",
         "-c:a", "pcm_s16le", ref])
    compare("project-sample.mp4", sample_mp4, ref)

    dual = os.path.join(ROOT, "tests/remux/dual-audio.mp4")
    ref2 = os.path.join(tmp, "dual_ref.wav")
    run(["ffmpeg", "-y", "-v", "error", "-i", dual, "-map", "0:a:1",
         "-c:a", "pcm_s16le", ref2])
    out2 = os.path.join(tmp, "dual_ours.wav")
    r = run([DEC, dual, "--track", "2", "--output", out2])
    check("dual-audio --track 2: exit 0", r.returncode == 0,
          r.stderr.strip()[:200])
    if r.returncode == 0:
        c1, s1, a = read_wav(ref2)
        c2, s2, b = read_wav(out2)
        errs = [abs(x - y) for x, y in zip(a, b)]
        mx = max(errs)
        rms = math.sqrt(sum(e * e for e in errs) / len(errs))
        print(f"       dual-track2: max_abs_err={mx} LSB rms_err={rms:.3f} LSB")
        check("dual-audio --track 2: counts exact",
              (c1, s1, len(a)) == (c2, s2, len(b)))
        check("dual-audio --track 2: within tolerance",
              mx <= 64 and rms <= 2.0, f"max={mx} rms={rms:.3f}")

    # MP3 (decode v2) fixtures: generated with libmp3lame, compared
    # against ffmpeg's decode with the same tolerances as AAC.
    src, ref = gen_mp3_fixture(tmp, "mp3_sine", sine, ["-b:a", "128k"], 1)
    compare("mp3-sine-mono", src, ref)

    src, ref = gen_mp3_fixture(tmp, "mp3_sine_st", sine, ["-b:a", "192k"], 2)
    compare("mp3-sine-stereo", src, ref)

    src, ref = gen_mp3_fixture(
        tmp, "mp3_noise",
        "anoisesrc=d=1:c=white:a=0.5:sample_rate=22050",
        ["-b:a", "64k"], 1)
    compare("mp3-noise-22050-mono", src, ref)

    src, ref = gen_mp3_fixture(
        tmp, "mp3_24k",
        "sine=frequency=330:sample_rate=24000:duration=1,volume=0.5",
        ["-b:a", "48k"], 1)
    compare("mp3-lsf-24000-mono", src, ref)

    src, ref = gen_mp3_fixture(
        tmp, "mp3_11025",
        "sine=frequency=440:sample_rate=11025:duration=1,volume=0.5",
        ["-b:a", "32k"], 1)
    compare("mp3-lsf-11025-mono", src, ref)

    src, ref = gen_mp3_fixture(tmp, "mp3_vbr", sine, ["-q:a", "4"], 1)
    compare("mp3-vbr-mono", src, ref)

    src, ref = gen_mp3_fixture(
        tmp, "mp3_id3", sine,
        ["-b:a", "128k", "-id3v2_version", "3",
         "-metadata", "title=DecodeTest"], 1)
    compare("mp3-id3-mono", src, ref)

    # Project MP3 fixture (ID3v2.4-tagged 128 kbps mono file).
    sample_mp3 = os.path.join(SAMPLES, "sample.mp3")
    ref = os.path.join(tmp, "samplemp3_ref.wav")
    run(["ffmpeg", "-y", "-v", "error", "-i", sample_mp3,
         "-c:a", "pcm_s16le", ref])
    compare("project-sample.mp3", sample_mp3, ref)

    # Error cases. First create the video-only fixture used below.
    run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi",
         "-i", "testsrc=duration=1:size=320x240:rate=10",
         "-c:v", "libx264", "-pix_fmt", "yuv420p",
         os.path.join(tmp, "vidonly.mp4")])
    out = os.path.join(tmp, "err.wav")
    # Layer II is rejected as an unsupported format.
    layer2 = os.path.join(tmp, "layer2.mp2")
    run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", sine,
         "-ac", "1", "-c:a", "mp2", layer2])
    expect_error("layer2-input",
                 [layer2, "--output", out],
                 "unsupported_format", out)
    # A truncated MP3 is a corrupt file.
    trunc = os.path.join(tmp, "trunc.mp3")
    with open(os.path.join(tmp, "mp3_sine.mp3"), "rb") as f:
        head = f.read(3000)
    with open(trunc, "wb") as f:
        f.write(head)
    expect_error("truncated-mp3",
                 [trunc, "--output", out],
                 "truncated", out)
    expect_error("mp3-track-out-of-range",
                 [os.path.join(tmp, "mp3_sine.mp3"), "--track", "2",
                  "--output", out],
                 "track_out_of_range", out)
    expect_error("wav-input",
                 [os.path.join(SAMPLES, "sample.wav"), "--output", out],
                 "unsupported_format", out)
    expect_error("broken-mp4",
                 [os.path.join(SAMPLES, "broken.mp4"), "--output", out],
                 "truncated", out)
    expect_error("no-audio",
                 [os.path.join(tmp, "vidonly.mp4"), "--output", out],
                 "no_audio_track", out)
    expect_error("track-out-of-range",
                 [sample_mp4, "--track", "5", "--output", out],
                 "track_out_of_range", out)
    expect_error("bad-output-ext",
                 [sample_mp4, "--output", os.path.join(tmp, "x.mp3")],
                 "unsupported_output", os.path.join(tmp, "x.mp3"))
    expect_error("output-is-input",
                 [sample_mp4, "--output", sample_mp4],
                 "output_is_input", None)
    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        sys.exit(1)
    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
