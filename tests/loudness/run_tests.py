#!/usr/bin/env python3
"""Loudness v0.1 acceptance tests. Run from anywhere; paths are absolute.

Generates known-signal WAV fixtures with ffmpeg, measures them with the
`loudness` binary and with ffmpeg's ebur128 / loudnorm scanners, and
reports the measured differences (Integrated LUFS, True Peak dBTP, LRA).
Also exercises the normalize flow (entry prediction, exit re-measurement
and checks) and the full structured-error surface.
"""
import json
import os
import re
import resource
import signal
import struct
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
LOUD = os.path.join(ROOT, "target/release/loudness")
DEC = os.path.join(ROOT, "target/release/decode")
SAMPLES = os.path.join(ROOT, "tests/samples")
FAILURES = []
DIFFS = []


def full_disk():
    """Let a program fail like on a full disk: no file can grow beyond 200
    bytes. Runs in the child, in front of the program."""
    signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
    resource.setrlimit(resource.RLIMIT_FSIZE, (200, 200))


def run(cmd, timeout=300, env=None, before=None):
    e = dict(os.environ)
    if env:
        e.update(env)
    return subprocess.run(cmd, capture_output=True, text=True,
                          timeout=timeout, env=e, preexec_fn=before)


def check(name, cond, detail=""):
    status = "OK " if cond else "FAIL"
    print(f"[{status}] {name} {detail}")
    if not cond:
        FAILURES.append(name)


def gen(tmp, name, args):
    out = os.path.join(tmp, name)
    r = run(["ffmpeg", "-y", "-v", "error"] + args + [out])
    assert r.returncode == 0, (name, r.stderr)
    return out


def ffmpeg_ref(path):
    """Reference measurement: ebur128 summary (I, LRA) + loudnorm JSON (I, TP, LRA)."""
    r = run(["ffmpeg", "-v", "info", "-i", path,
             "-af", "ebur128=peak=true", "-f", "null", "-"])
    txt = r.stderr
    i_vals = re.findall(r"^\s*I:\s+(-?[\d.]+) LUFS", txt, re.M)
    lra_vals = re.findall(r"^\s*LRA:\s+(-?[\d.]+) LU", txt, re.M)
    ref = {}
    if i_vals:
        ref["ebur_i"] = float(i_vals[-1])
    if lra_vals:
        ref["ebur_lra"] = float(lra_vals[-1])
    r = run(["ffmpeg", "-v", "info", "-i", path,
             "-af", "loudnorm=print_format=json", "-f", "null", "-"])
    m = re.findall(r"\{[^{}]*\"input_i\"[^{}]*\}", r.stderr, re.S)
    if m:
        j = json.loads(m[-1])
        ref["ln_i"] = float(j["input_i"])
        ref["ln_tp"] = float(j["input_tp"])
        ref["ln_lra"] = float(j["input_lra"])
    return ref


def measure(path, *extra):
    r = run([LOUD] + list(extra) + [path])
    return r


def compare_fixture(name, path, tol_i=0.2, tol_tp=0.5, tol_lra=1.0,
                    skip_ln_i=False):
    ref = ffmpeg_ref(path)
    r = measure(path)
    check(f"{name}: measure exit 0", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return
    rep = json.loads(r.stdout)
    m = rep["measurement"]
    ours_i = m["integrated_lufs"]
    ours_tp = m["true_peak_dbtp"]
    ours_lra = m["lra_lu"]
    line = f"ours I={ours_i} TP={ours_tp} LRA={ours_lra}"
    if "ebur_i" in ref:
        d = abs(ours_i - ref["ebur_i"])
        line += f" | ebur128 I={ref['ebur_i']} dI={d:.3f}"
        DIFFS.append((name, "integrated_vs_ebur128", d))
        check(f"{name}: integrated within {tol_i} of ebur128", d <= tol_i,
              f"dI={d:.3f}")
    if "ln_i" in ref:
        d = abs(ours_i - ref["ln_i"])
        line += f" | loudnorm I={ref['ln_i']} dI={d:.3f}"
        DIFFS.append((name, "integrated_vs_loudnorm", d))
        if not skip_ln_i:
            check(f"{name}: integrated within {tol_i} of loudnorm",
                  d <= tol_i, f"dI={d:.3f}")
    if "ln_tp" in ref:
        d = abs(ours_tp - ref["ln_tp"])
        line += f" | loudnorm TP={ref['ln_tp']} dTP={d:.3f}"
        DIFFS.append((name, "truepeak_vs_loudnorm", d))
        check(f"{name}: true peak within {tol_tp} of loudnorm", d <= tol_tp,
              f"dTP={d:.3f}")
    if "ebur_lra" in ref and ours_lra is not None:
        d = abs(ours_lra - ref["ebur_lra"])
        line += f" | ebur128 LRA={ref['ebur_lra']} dLRA={d:.3f}"
        DIFFS.append((name, "lra_vs_ebur128", d))
        check(f"{name}: LRA within {tol_lra} of ebur128", d <= tol_lra,
              f"dLRA={d:.3f}")
    print(f"       {line}")


def expect_error(name, args, code, out_path=None, exit_code=1):
    if out_path and os.path.exists(out_path):
        os.remove(out_path)
    r = run([LOUD] + args)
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
    if out_path:
        check(f"error {name}: no output left", not os.path.exists(out_path))


def main():
    tmp = tempfile.mkdtemp(prefix="loudness-tests-")
    print(f"fixtures in {tmp}")

    # ---- known-signal fixtures (all generated by ffmpeg) ----
    sine48 = gen(tmp, "sine48.wav",
                 ["-f", "lavfi", "-i",
                  "sine=frequency=1000:sample_rate=48000:duration=10",
                  "-ac", "2", "-af", "volume=0.25", "-c:a", "pcm_s16le"])
    sine44 = gen(tmp, "sine44.wav",
                 ["-f", "lavfi", "-i",
                  "sine=frequency=1000:sample_rate=44100:duration=10",
                  "-af", "volume=0.25", "-c:a", "pcm_s16le"])
    sine32 = gen(tmp, "sine32.wav",
                 ["-f", "lavfi", "-i",
                  "sine=frequency=1000:sample_rate=32000:duration=10",
                  "-ac", "2", "-af", "volume=0.25", "-c:a", "pcm_s16le"])
    sine24 = gen(tmp, "sine24.wav",
                 ["-f", "lavfi", "-i",
                  "sine=frequency=997:sample_rate=24000:duration=10",
                  "-ac", "2", "-af", "volume=0.25", "-c:a", "pcm_s16le"])
    noise = gen(tmp, "noise.wav",
                ["-f", "lavfi", "-i",
                 "anoisesrc=d=10:c=white:a=0.3:sample_rate=48000",
                 "-ac", "2", "-c:a", "pcm_s16le"])
    # two-level material: 6 s loud sine + 6 s quiet sine (relative gate)
    loud_part = gen(tmp, "loud_part.wav",
                    ["-f", "lavfi", "-i",
                     "sine=frequency=1000:sample_rate=48000:duration=6",
                     "-ac", "2", "-af", "volume=0.5", "-c:a", "pcm_s16le"])
    quiet_part = gen(tmp, "quiet_part.wav",
                     ["-f", "lavfi", "-i",
                      "sine=frequency=1000:sample_rate=48000:duration=6",
                      "-ac", "2", "-af", "volume=0.005", "-c:a", "pcm_s16le"])
    gated = gen(tmp, "gated.wav",
                ["-i", loud_part, "-i", quiet_part,
                 "-filter_complex", "[0:a][1:a]concat=n=2:v=0:a=1",
                 "-c:a", "pcm_s16le"])
    # impulse train: low integrated loudness, peaks near full scale
    impulse = gen(tmp, "impulse.wav",
                  ["-f", "lavfi", "-i",
                   "aevalsrc=0.99*eq(mod(n\\,48000)\\,0):s=48000:d=10",
                   "-ac", "2", "-c:a", "pcm_s16le"])
    silence = gen(tmp, "silence.wav",
                  ["-f", "lavfi", "-i",
                   "anullsrc=r=48000:cl=stereo", "-t", "5",
                   "-c:a", "pcm_s16le"])
    # peak around -75 dBFS: representable in s16 (a much quieter signal
    # would quantize to digital silence) but below the -70 LUFS gate
    veryquiet = gen(tmp, "veryquiet.wav",
                    ["-f", "lavfi", "-i",
                     "sine=frequency=1000:sample_rate=48000:duration=5",
                     "-ac", "2", "-af", "volume=0.002",
                     "-c:a", "pcm_s16le"])
    # 24-bit and 8-bit variants of the 48k sine
    sine48_24 = gen(tmp, "sine48_24.wav",
                    ["-i", sine48, "-c:a", "pcm_s24le"])
    sine48_u8 = gen(tmp, "sine48_u8.wav",
                    ["-i", sine48, "-c:a", "pcm_u8"])

    # ---- measurement cross-checks vs ffmpeg ----
    compare_fixture("sine-1k-stereo-48k", sine48)
    compare_fixture("sine-1k-mono-44k1", sine44)
    compare_fixture("sine-1k-stereo-32k", sine32)
    compare_fixture("sine-997-stereo-24k", sine24)
    compare_fixture("white-noise-48k", noise)
    compare_fixture("two-level-gated", gated)
    compare_fixture("sine-24bit", sine48_24)
    compare_fixture("sine-8bit", sine48_u8, tol_i=0.35, tol_tp=0.8)

    # impulse train: loudnorm resamples internally to 192 kHz and its
    # integrated value deviates on this pathological signal (it disagrees
    # with ffmpeg's own ebur128 scanner by >1 LU); assert against the
    # ebur128 scanner only, loudnorm diff is printed for the record.
    compare_fixture("impulse-train", impulse, tol_i=0.3, tol_tp=1.0,
                    tol_lra=2.0, skip_ln_i=True)

    # ---- silence / unmeasurable ----
    r = measure(silence)
    check("silence: measure exit 0", r.returncode == 0, r.stderr.strip()[:160])
    if r.returncode == 0:
        m = json.loads(r.stdout)["measurement"]
        check("silence: integrated null", m["integrated_lufs"] is None)
        check("silence: true peak null", m["true_peak_dbtp"] is None)
        check("silence: note present", bool(m.get("note")),
              str(m.get("note"))[:80])
    r = measure(veryquiet)
    check("veryquiet: measure exit 0", r.returncode == 0,
          r.stderr.strip()[:160])
    if r.returncode == 0:
        m = json.loads(r.stdout)["measurement"]
        check("veryquiet: integrated null (below abs gate)",
              m["integrated_lufs"] is None, f"I={m['integrated_lufs']}")
        check("veryquiet: sample peak still reported",
              m["sample_peak_dbfs"] is not None)

    # ---- decode-produced WAV (interface with decode v1) ----
    dec_out = os.path.join(tmp, "decoded.wav")
    r = run([DEC, os.path.join(SAMPLES, "sample.mp4"),
             "--output", dec_out])
    check("decode sample.mp4 exit 0", r.returncode == 0,
          r.stderr.strip()[:160])
    if r.returncode == 0:
        compare_fixture("decode-output-wav", dec_out)

    # project sample.wav (existing WAV fixture)
    compare_fixture("project-sample.wav",
                    os.path.join(SAMPLES, "sample.wav"))

    # ---- normalize flow ----
    out = os.path.join(tmp, "norm.wav")
    r = run([LOUD, sine48, "--output", out, "--target", "-16",
             "--true-peak", "-1"])
    check("normalize: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        check("normalize: verified true", rep.get("verified") is True)
        names = {c["name"]: c for c in rep["checks"]}
        check("normalize: checks present",
              {"integrated_loudness", "true_peak", "sample_count",
               "sample_rate", "channels", "mismatched_samples"} <= set(names),
              ",".join(names))
        check("normalize: all checks ok",
              all(c["ok"] for c in rep["checks"]))
        check("normalize: gain ~ +x dB reported",
              abs(rep["applied_gain_db"] -
                  (-16 - rep["measurement"]["integrated_lufs"])) <= 0.011,
              f"gain={rep['applied_gain_db']}")
        ref = ffmpeg_ref(out)
        if "ebur_i" in ref:
            d = abs(ref["ebur_i"] - (-16.0))
            print(f"       normalized output: ffmpeg I={ref['ebur_i']} "
                  f"(target -16, diff {d:.3f})")
            check("normalize: ffmpeg confirms target within 0.3",
                  d <= 0.3, f"d={d:.3f}")

    # the other sample widths: the exit compares every written sample (noise
    # for 8 bits, because the sine uses only six of the 256 values there and
    # rounding alone puts it 0.2 dB off the target)
    noise_u8 = gen(tmp, "noise_u8.wav", ["-i", noise, "-c:a", "pcm_u8"])
    for bits, src in ((24, sine48_24), (8, noise_u8)):
        r = run([LOUD, src, "--output", os.path.join(tmp, f"norm{bits}.wav"),
                 "--target", "-16"])
        check(f"normalize {bits}-bit: exit 0", r.returncode == 0,
              r.stderr.strip()[:200])
        if r.returncode == 0:
            last = json.loads(r.stdout)["checks"][-1]
            check(f"normalize {bits}-bit: every written sample compared",
                  last == {"name": "mismatched_samples", "expected": "0",
                           "actual": "0", "ok": True}, json.dumps(last))

    # an odd number of 8-bit samples: the samples end in the middle of a word,
    # and RIFF wants a byte behind them that only the size of the file counts
    odd = os.path.join(tmp, "odd.wav")
    values = bytes(128 + (n * 37 % 101) - 50 for n in range(48001))
    with open(odd, "wb") as f:
        f.write(b"RIFF" + struct.pack("<I", 36 + 48001 + 1) + b"WAVEfmt "
                + struct.pack("<IHHIIHH", 16, 1, 1, 48000, 48000, 1, 8)
                + b"data" + struct.pack("<I", 48001) + values + b"\0")
    odd_out = os.path.join(tmp, "norm-odd.wav")
    r = run([LOUD, odd, "--output", odd_out, "--target", "-20"])
    check("normalize an odd number of samples: exit 0", r.returncode == 0,
          r.stderr.strip()[:200])
    if r.returncode == 0:
        with open(odd_out, "rb") as f:
            written = f.read()
        sizes = (len(written), struct.unpack_from("<I", written, 4)[0],
                 struct.unpack_from("<I", written, 40)[0])
        check("normalize an odd number of samples: padded, and all sizes right",
              sizes == (44 + 48001 + 1, 36 + 48001 + 1, 48001)
              and written[-1] == 0, str(sizes))

    # normalize without --true-peak -> no true_peak check
    out2 = os.path.join(tmp, "norm2.wav")
    r = run([LOUD, sine48, "--output", out2, "--target", "-20"])
    check("normalize no-TP: exit 0", r.returncode == 0,
          r.stderr.strip()[:200])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        check("normalize no-TP: no true_peak check",
              all(c["name"] != "true_peak" for c in rep["checks"]))

    # negative gain (attenuation)
    out3 = os.path.join(tmp, "norm3.wav")
    r = run([LOUD, sine48, "--output", out3, "--target", "-30",
             "--true-peak", "-6"])
    check("normalize attenuate: exit 0", r.returncode == 0,
          r.stderr.strip()[:200])
    if r.returncode == 0:
        check("normalize attenuate: verified",
              json.loads(r.stdout).get("verified") is True)

    # ---- report formats ----
    r = run([LOUD, "--format", "xml", sine48])
    check("xml: exit 0", r.returncode == 0, r.stderr.strip()[:160])
    if r.returncode == 0:
        check("xml: root element", "<loudness>" in r.stdout
              or "<loudness " in r.stdout)
        check("xml: measurement element", "<measurement" in r.stdout)
    r = run([LOUD, "--format", "csv", sine48])
    check("csv: exit 0", r.returncode == 0, r.stderr.strip()[:160])
    if r.returncode == 0:
        rows = [ln.split(",")[0] for ln in r.stdout.strip().split("\n")]
        check("csv: rows", rows == ["omva", "input", "measurement", "check", "verified"], ",".join(rows))

    # ---- telemetry hook ----
    log = os.path.join(tmp, "usage.jsonl")
    r = run([LOUD, sine48], env={"OMVA_USAGE_LOG": log})
    check("telemetry: run ok", r.returncode == 0)
    if os.path.exists(log):
        lines = open(log).read().strip().split("\n")
        rec = json.loads(lines[-1])
        check("telemetry: tool recorded", rec.get("tool") == "loudness",
              lines[-1][:120])
        check("telemetry: no paths in record",
              sine48 not in lines[-1])
    else:
        check("telemetry: log written", False, "no log file")

    # ---- error surface ----
    expect_error("file-not-found",
                 [os.path.join(tmp, "nope.wav")], "file_not_found")
    expect_error("decode-required-mp4",
                 [os.path.join(SAMPLES, "sample.mp4"),
                  "--output", os.path.join(tmp, "e.wav"),
                  "--target", "-16"],
                 "decode_required", os.path.join(tmp, "e.wav"))
    expect_error("decode-required-mp3",
                 [os.path.join(SAMPLES, "sample.mp3")], "decode_required")
    expect_error("not-media",
                 [os.path.join(SAMPLES, "notmedia.txt")],
                 "unsupported_format")
    # float WAV -> unsupported_format
    floatwav = gen(tmp, "float.wav", ["-i", sine48, "-c:a", "pcm_f32le"])
    expect_error("float-wav", [floatwav], "unsupported_format")
    # 5.1ch -> unsupported_format in v0.1
    ch6 = gen(tmp, "ch6.wav",
              ["-f", "lavfi", "-i",
               "sine=frequency=1000:sample_rate=48000:duration=2",
               "-ac", "6", "-c:a", "pcm_s16le"])
    expect_error("six-channels", [ch6], "unsupported_format")
    # truncated WAV (data chunk runs past EOF)
    raw = open(sine48, "rb").read()
    trunc = os.path.join(tmp, "trunc.wav")
    open(trunc, "wb").write(raw[:len(raw) // 2])
    expect_error("truncated", [trunc], "truncated")
    # what the error is about, for programs
    r = run([LOUD, trunc])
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
    r = run([LOUD, other])
    check("other-format: details name the format",
          json.loads(r.stderr)["error"].get("details") == {"format": "wavpack"},
          r.stderr[:200])
    # a WAV without the chunk that holds the samples
    nodata = os.path.join(tmp, "nodata.wav")
    open(nodata, "wb").write(b"RIFF" + struct.pack("<I", 28) + b"WAVEfmt "
                             + struct.pack("<IHHIIHH", 16, 1, 1, 48000, 96000, 2, 16))
    expect_error("no-data-chunk", [nodata], "missing_required_box")
    # invalid header: a complete, well-formed-length WAV whose fmt chunk
    # declares channels = 0
    fmt = struct.pack("<HHIIHH", 1, 0, 48000, 0, 0, 16)
    data = b"\x00\x00" * 100
    riff = (b"RIFF" + struct.pack("<I", 4 + 8 + len(fmt) + 8 + len(data))
            + b"WAVE" + b"fmt " + struct.pack("<I", len(fmt)) + fmt
            + b"data" + struct.pack("<I", len(data)) + data)
    badhdr = os.path.join(tmp, "badhdr.wav")
    open(badhdr, "wb").write(riff)
    expect_error("invalid-header", [badhdr], "invalid_header")
    # target_unreachable: impulse train cannot reach -10 LUFS under -3 dBTP
    tu_out = os.path.join(tmp, "tu.wav")
    expect_error("target-unreachable",
                 [impulse, "--output", tu_out, "--target", "-10",
                  "--true-peak", "-3"],
                 "target_unreachable", tu_out)
    # normalize silence -> target_unreachable, no output
    sil_out = os.path.join(tmp, "sil.wav")
    expect_error("normalize-silence",
                 [silence, "--output", sil_out, "--target", "-16"],
                 "target_unreachable", sil_out)
    # output exists / overwrite
    exist_out = os.path.join(tmp, "exists.wav")
    open(exist_out, "wb").write(b"x")
    expect_error("output-exists",
                 [sine48, "--output", exist_out, "--target", "-16"],
                 "output_exists")
    r = run([LOUD, sine48, "--output", exist_out, "--target", "-16",
             "--overwrite"])
    check("overwrite: exit 0", r.returncode == 0, r.stderr.strip()[:160])
    # output is input
    expect_error("output-is-input",
                 [sine48, "--output", sine48, "--target", "-16"],
                 "output_is_input")
    # ---- temp-file write path (spec v0.2 section 5.4) ------------------
    # Exit-verification failure with a pre-existing output: the impulse
    # train cannot reach -10 LUFS once the gained samples clip at full
    # scale, and with no --true-peak ceiling the entry prediction does
    # not stop the run, so the failure surfaces in the exit verification
    # of the .part file (integrated_loudness check). The pre-existing
    # output must keep its original bytes and no .part may remain.
    keep_out = os.path.join(tmp, "keep.wav")
    open(keep_out, "wb").write(b"PRE-EXISTING")
    r = run([LOUD, impulse, "--output", keep_out, "--target", "-10",
             "--overwrite"])
    ok = r.returncode == 1
    if ok:
        try:
            err = json.loads(r.stderr)
            ok = err["error"]["code"] == "target_unreachable"
        except Exception:
            ok = False
    check("error verify-fail-keeps-output", ok, r.stderr.strip()[:160])
    check("verify-fail: pre-existing output kept",
          open(keep_out, "rb").read() == b"PRE-EXISTING")
    check("verify-fail: no .part left",
          not [n for n in os.listdir(tmp) if n.endswith(".part")])
    # Write failure with a pre-existing output, in the middle of the .part
    # file. The code must be
    # write_failed (split out of io_error per registry D3 / spec section
    # 7) and the pre-existing output must be untouched.
    wf_out = os.path.join(tmp, "writefail.wav")
    open(wf_out, "wb").write(b"PRE-EXISTING")
    r = run([LOUD, sine48, "--output", wf_out, "--target", "-16",
             "--overwrite"], before=full_disk)
    ok = r.returncode == 1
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
    # invalid ranges
    expect_error("true-peak-positive",
                 [sine48, "--output", os.path.join(tmp, "x.wav"),
                  "--target", "-16", "--true-peak", "1.5"],
                 "invalid_range", os.path.join(tmp, "x.wav"))
    expect_error("target-not-numeric",
                 [sine48, "--output", os.path.join(tmp, "x.wav"),
                  "--target", "abc"],
                 "invalid_range", os.path.join(tmp, "x.wav"))
    expect_error("output-without-target",
                 [sine48, "--output", os.path.join(tmp, "x.wav")],
                 "invalid_range", os.path.join(tmp, "x.wav"))
    expect_error("target-without-output",
                 [sine48, "--target", "-16"], "invalid_range")
    # usage errors -> exit 2
    r = run([LOUD])
    check("usage: no args exit 2", r.returncode == 2)
    r = run([LOUD, "--format", "yaml", sine48])
    check("usage: bad format exit 2", r.returncode == 2)

    print()
    print("== measured differences (ours vs ffmpeg) ==")
    for name, kind, d in DIFFS:
        print(f"  {name}: {kind} diff = {d:.3f}")
    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        sys.exit(1)
    print("ALL TESTS PASSED")


if __name__ == "__main__":
    main()
