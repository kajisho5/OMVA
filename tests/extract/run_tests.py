#!/usr/bin/env python3
"""Extract v1 acceptance tests. Run from anywhere; paths are absolute."""
import json
import os
import struct
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
EXTRACT = os.path.join(ROOT, "target/release/extract")
PROBE = os.path.join(ROOT, "target/release/probe")
TD = os.path.join(ROOT, "tests/extract")
SAMPLE = os.path.join(ROOT, "tests/samples/sample.mp4")
DUAL = os.path.join(ROOT, "tests/remux/dual-audio.mp4")
CUTSRC = os.path.join(ROOT, "tests/cut/cut-src.mp4")
VIDEO_ONLY = os.path.join(TD, "video-only.mp4")
FAILURES = []


def run(cmd, timeout=20):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)


def check(name, cond, detail=""):
    status = "OK " if cond else "FAIL"
    print(f"[{status}] {name} {detail}")
    if not cond:
        FAILURES.append(name)


def probe_json(path, binary=PROBE):
    r = run([binary, "--format", "json", path])
    if r.returncode != 0:
        return None
    return json.loads(r.stdout)


def ffprobe_json(path):
    r = run(["ffprobe", "-v", "error", "-show_streams", "-show_format",
             "-of", "json", path])
    return json.loads(r.stdout)


def packet_hashes(path, stream_sel):
    """[(size, md5), ...] for the selected stream, in file order."""
    r = run(["ffprobe", "-v", "error", "-select_streams", stream_sel,
             "-show_entries", "packet=size,data_hash", "-show_data_hash", "md5",
             "-of", "csv=p=0", path])
    out = []
    for ln in r.stdout.strip().splitlines():
        parts = [p.strip() for p in ln.split(",")]
        if len(parts) >= 2 and parts[0].isdigit():
            out.append((int(parts[0]), parts[1]))
    return out


def ftyp_major(path):
    with open(path, "rb") as f:
        head = f.read(16)
    return head[8:12].decode("latin1")


def fresh(path):
    if os.path.exists(path):
        os.remove(path)
    return path


def main():
    # ---------- Test 1: sample.mp4, default (only audio track) ----------
    out1 = fresh(os.path.join(TD, "out-sample.m4a"))
    r = run([EXTRACT, SAMPLE, "--output", out1])
    check("t1 exit 0", r.returncode == 0, r.stderr[:200])
    rep = json.loads(r.stdout)
    ext = rep["extract"]
    print("   extract report:", json.dumps(ext))
    check("t1 extract section", ext == {"audio_tracks": 1, "selected_audio_track": 1,
                                        "selected_stream_index": 1, "codec_name": "aac"},
          str(ext))
    check("t1 verified true", rep["verified"] is True)
    check("t1 all checks ok", all(c["ok"] for c in rep["checks"]),
          str([c["name"] for c in rep["checks"] if not c["ok"]]))
    check("t1 ftyp major is M4A", ftyp_major(out1) == "M4A ", ftyp_major(out1))

    p_out = probe_json(out1)
    check("t1 probe: 1 stream", len(p_out["streams"]) == 1, str(len(p_out["streams"])))
    s = p_out["streams"][0]
    check("t1 probe stream fields",
          s["codec_name"] == "aac" and s["codec_type"] == "audio"
          and s["sample_rate"] == 44100 and s["channels"] == 1
          and abs(s["duration"] - 10.0) <= 0.05,
          json.dumps({k: s.get(k) for k in ("codec_name", "sample_rate", "channels", "duration")}))
    check("t1 probe format duration ~= 10.0",
          abs(p_out["format"]["duration"] - 10.0) <= 0.05, str(p_out["format"]["duration"]))

    f_out = ffprobe_json(out1)
    fs = f_out["streams"][0]
    check("t1 ffprobe stream fields",
          len(f_out["streams"]) == 1 and fs["codec_name"] == "aac"
          and fs["sample_rate"] == "44100" and fs["channels"] == 1
          and abs(float(fs["duration"]) - 10.0) <= 0.05,
          json.dumps({k: fs.get(k) for k in ("codec_name", "sample_rate", "channels", "duration")}))
    check("t1 ffprobe format duration ~= 10.0",
          abs(float(f_out["format"]["duration"]) - 10.0) <= 0.05,
          f_out["format"]["duration"])

    # packet-level: output packets == input audio packets, byte for byte
    in_pk = packet_hashes(SAMPLE, "a:0")
    out_pk = packet_hashes(out1, "a:0")
    check("t1 packets identical to input audio (count+hash)",
          in_pk == out_pk, f"in={len(in_pk)} out={len(out_pk)}")

    # ---------- Test 2: ffmpeg -vn -c:a copy comparison ----------
    ff_out = fresh(os.path.join(TD, "ffmpeg-sample.m4a"))
    run(["ffmpeg", "-y", "-v", "error", "-i", SAMPLE, "-vn", "-c:a", "copy", ff_out])
    ff_pk = packet_hashes(ff_out, "a:0")
    check("t2 packets identical to ffmpeg extraction", ff_pk == out_pk,
          f"ffmpeg={len(ff_pk)} ours={len(out_pk)}")
    p_ff = probe_json(ff_out)
    check("t2 probe fields match ffmpeg output",
          p_ff["streams"][0]["codec_name"] == s["codec_name"]
          and p_ff["streams"][0]["sample_rate"] == s["sample_rate"]
          and p_ff["streams"][0]["channels"] == s["channels"]
          and abs(p_ff["streams"][0]["duration"] - s["duration"]) <= 0.05,
          f"ffmpeg dur={p_ff['streams'][0]['duration']} ours={s['duration']}")

    # ---------- Test 3: dual-audio, default = first audio ----------
    out3 = fresh(os.path.join(TD, "out-dual-default.m4a"))
    r = run([EXTRACT, DUAL, "--output", out3])
    check("t3 exit 0", r.returncode == 0, r.stderr[:200])
    rep3 = json.loads(r.stdout)
    ext3 = rep3["extract"]
    check("t3 extract section (2 tracks, selected 1, stream idx 1)",
          ext3["audio_tracks"] == 2 and ext3["selected_audio_track"] == 1
          and ext3["selected_stream_index"] == 1, str(ext3))
    check("t3 packets == input audio #1", packet_hashes(out3, "a:0") == packet_hashes(DUAL, "a:0"))

    # ---------- Test 4: dual-audio, --track 2 ----------
    out4 = fresh(os.path.join(TD, "out-dual-t2.m4a"))
    r = run([EXTRACT, DUAL, "--output", out4, "--track", "2"])
    check("t4 exit 0", r.returncode == 0, r.stderr[:200])
    rep4 = json.loads(r.stdout)
    ext4 = rep4["extract"]
    check("t4 extract section (selected 2, stream idx 2)",
          ext4["audio_tracks"] == 2 and ext4["selected_audio_track"] == 2
          and ext4["selected_stream_index"] == 2, str(ext4))
    check("t4 verified true", rep4["verified"] is True)
    check("t4 packets == input audio #2", packet_hashes(out4, "a:0") == packet_hashes(DUAL, "a:1"))
    ff4 = fresh(os.path.join(TD, "ffmpeg-dual-t2.m4a"))
    run(["ffmpeg", "-y", "-v", "error", "-i", DUAL, "-map", "0:a:1",
         "-vn", "-c:a", "copy", ff4])
    check("t4 packets == ffmpeg -map 0:a:1", packet_hashes(ff4, "a:0") == packet_hashes(out4, "a:0"))

    # ---------- Test 5: cut-src.mp4 ----------
    out5 = fresh(os.path.join(TD, "out-cutsrc.m4a"))
    r = run([EXTRACT, CUTSRC, "--output", out5])
    check("t5 cut-src exit 0 + verified", r.returncode == 0 and json.loads(r.stdout)["verified"] is True,
          r.stderr[:160])
    check("t5 packets == input audio", packet_hashes(out5, "a:0") == packet_hashes(CUTSRC, "a:0"))

    # ---------- Test 6: --no-faststart ----------
    out6 = fresh(os.path.join(TD, "out-nofs.m4a"))
    r = run([EXTRACT, "--no-faststart", SAMPLE, "--output", out6])
    check("t6 --no-faststart exit 0 + verified",
          r.returncode == 0 and json.loads(r.stdout)["verified"] is True, r.stderr[:160])
    with open(out6, "rb") as fh:
        data = fh.read()
    check("t6 moov after mdat", data.find(b"moov") > data.find(b"mdat"))

    # ---------- subtitles beside the sound ----------
    out7 = fresh(os.path.join(TD, "out-subs.m4a"))
    r = run([EXTRACT, os.path.join(ROOT, "tests/remux/with-subs.mp4"), "--output", out7])
    check("t7 input with subtitles", r.returncode == 0 and json.loads(r.stdout)["verified"] is True
          and len(probe_json(out7)["streams"]) == 1, r.stderr[:160])

    # ---------- formats ----------
    for fmt in ("xml", "csv"):
        outf = fresh(os.path.join(TD, f"out-fmt.{fmt}.m4a"))
        r = run([EXTRACT, "--format", fmt, DUAL, "--output", outf, "--track", "2"])
        needle = "selected_audio_track" if fmt == "xml" else "extract,2,2,2,aac"
        check(f"fmt {fmt} exit 0 and carries selection info",
              r.returncode == 0 and needle in r.stdout,
              r.stdout[:160].replace("\n", " "))

    # ---------- Error cases ----------
    def expect_err(name, args, category, code, outp=None):
        outp = outp or os.path.join(TD, "err-out.m4a")
        fresh(outp)
        try:
            r = run([EXTRACT] + args, timeout=10)
        except subprocess.TimeoutExpired:
            check(name, False, "TIMEOUT (hang)")
            return
        ok = r.returncode == 1
        try:
            e = json.loads(r.stderr)["error"]
            ok = ok and e["category"] == category and e["code"] == code
            detail = f"{e['category']}/{e['code']}"
        except Exception:
            ok = False
            detail = r.stderr[:160]
        leftover = os.path.exists(outp) or os.path.exists(outp + ".part")
        check(name, ok and not leftover, detail + (" LEFTOVER FILE!" if leftover else ""))

    eo = os.path.join(TD, "err-out.m4a")
    expect_err("e1 video-only input -> no_audio_track",
               [VIDEO_ONLY, "--output", eo], "unsupported_format", "no_audio_track")
    expect_err("e2 missing input",
               [os.path.join(TD, "nope.mp4"), "--output", eo], "io_error", "file_not_found")
    expect_err("e3 broken mp4",
               [os.path.join(ROOT, "tests/samples/broken.mp4"), "--output", eo],
               "corrupt_file", "truncated")
    expect_err("e4 --track 3 on dual (2 audio)",
               [DUAL, "--output", eo, "--track", "3"], "invalid_argument", "track_out_of_range")
    expect_err("e5 --track 2 on single-audio",
               [SAMPLE, "--output", eo, "--track", "2"], "invalid_argument", "track_out_of_range")
    expect_err("e6 --track 0",
               [SAMPLE, "--output", eo, "--track", "0"], "invalid_argument", "track_out_of_range")
    expect_err("e7 .wav output -> decode_required",
               [SAMPLE, "--output", os.path.join(TD, "err-out.wav")],
               "unsupported_format", "decode_required", outp=os.path.join(TD, "err-out.wav"))
    expect_err("e9 not media",
               [os.path.join(ROOT, "tests/samples/notmedia.txt"), "--output", eo],
               "unsupported_format", "unsupported_format")

    # output exists / output == input
    r = run([EXTRACT, SAMPLE, "--output", out1])  # out1 exists from t1
    e = json.loads(r.stderr)["error"]
    check("e10 existing output -> output_exists",
          r.returncode == 1 and e["category"] == "io_error" and e["code"] == "output_exists",
          f"{e['category']}/{e['code']}")
    r = run([EXTRACT, SAMPLE, "--output", SAMPLE])
    e = json.loads(r.stderr)["error"]
    check("e11 output == input -> output_is_input",
          r.returncode == 1 and e["category"] == "io_error" and e["code"] == "output_is_input",
          f"{e['category']}/{e['code']}")

    # usage errors -> exit 2
    r = run([EXTRACT, SAMPLE, "--output", os.path.join(TD, "x.m4a"), "--track", "abc"])
    check("e12 non-numeric --track -> exit 2", r.returncode == 2, str(r.returncode))
    r = run([EXTRACT, SAMPLE])
    check("e13 missing --output -> exit 2", r.returncode == 2, str(r.returncode))

    print()
    if FAILURES:
        print("FAILURES:", FAILURES)
        return 1
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
