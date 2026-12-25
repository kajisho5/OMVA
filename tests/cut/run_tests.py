#!/usr/bin/env python3
"""Cut v1 acceptance tests. Run from anywhere; paths are absolute."""
import json
import subprocess
import sys
import os

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
CUT = os.path.join(ROOT, "target/release/cut")
PROBE = os.path.join(ROOT, "target/release/probe")
TD = os.path.join(ROOT, "tests/cut")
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


def packet_count(path, stream_sel):
    r = run(["ffprobe", "-v", "error", "-select_streams", stream_sel,
             "-show_entries", "packet=pts_time", "-of", "csv=p=0", path])
    return [ln for ln in r.stdout.strip().splitlines() if ln.strip()]


def framemd5_hashes(path, sel):
    r = run(["ffmpeg", "-v", "error", "-i", path, "-map", sel,
             "-f", "framemd5", "-"], timeout=60)
    hashes = []
    for ln in r.stdout.splitlines():
        if ln.startswith("#") or not ln.strip():
            continue
        parts = [p.strip() for p in ln.split(",")]
        # stream, dts, pts, duration, size, hash
        hashes.append((int(parts[2]), parts[5]))
    return hashes


def main():
    src = os.path.join(TD, "cut-src.mp4")
    dual = os.path.join(TD, "cut-dual.mp4")

    # ---------- Test 1: basic cut 3.2 -> 7.0 on cut-src ----------
    out1 = os.path.join(TD, "out-3.2-7.0.mp4")
    if os.path.exists(out1):
        os.remove(out1)
    # 3.21 lies within the picture that appears at 3.2.
    r = run([CUT, src, "--output", out1, "--start", "3.21", "--end", "7.0"])
    check("t1 exit 0", r.returncode == 0, r.stderr[:200])
    rep = json.loads(r.stdout)
    cut = rep["cut"]
    print("   cut report:", json.dumps(cut))
    check("t1 actual_start == 3.2 (the picture on the screen)", abs(cut["actual_start"] - 3.2) < 1e-6,
          f"actual={cut['actual_start']}")
    check("t1 hidden_before states what stays in the file", 0.2 <= cut["hidden_before"] < 0.25,
          f"{cut['hidden_before']}")
    check("t1 actual_end ~= 7.0", abs(cut["actual_end"] - 7.0) < 0.04,
          f"actual={cut['actual_end']}")
    check("t1 verified true", rep["verified"] is True)
    check("t1 all checks ok", all(c["ok"] for c in rep["checks"]),
          str([c["name"] for c in rep["checks"] if not c["ok"]]))

    p_out = probe_json(out1)
    f_out = ffprobe_json(out1)
    v = p_out["streams"][0]
    a = p_out["streams"][1]
    check("t1 probe video duration ~= 3.8", abs(v["duration"] - 3.8) <= 0.05, str(v["duration"]))
    check("t1 probe audio duration ~= 3.8", abs(a["duration"] - 3.8) <= 0.05, str(a["duration"]))
    check("t1 ffprobe format duration ~= 3.8",
          abs(float(f_out["format"]["duration"]) - 3.8) <= 0.05, f_out["format"]["duration"])
    vpk = packet_count(out1, "v:0")
    apk = packet_count(out1, "a:0")
    # The pictures from the key frame at 3.0 on, and the sound that belongs to them.
    check("t1 video packets == 120", len(vpk) == 120, str(len(vpk)))
    check("t1 audio packets in 171..174", 171 <= len(apk) <= 174, str(len(apk)))

    # framemd5: output video hashes == input hashes for pts in [3.2, 7.0)
    in_hash = framemd5_hashes(src, "0:v")
    out_hash = framemd5_hashes(out1, "0:v")
    in_range = [h for pts, h in in_hash if 96 <= pts < 210]  # decoded tb is 1/30
    check("t1 framemd5 video content matches input range",
          [h for _, h in out_hash] == in_range,
          f"out={len(out_hash)} in_range={len(in_range)}")

    # The same with the lead-in on the screen: everything from the key frame on.
    out1s = os.path.join(TD, "out-3.2-7.0-show.mp4")
    r = run([CUT, src, "--output", out1s, "--overwrite", "--start", "3.21", "--end", "7.0", "--lead-in", "show"])
    check("t1 --lead-in show exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        shown = json.loads(r.stdout)["cut"]
        check("t1 --lead-in show: actual_start == 3.0", abs(shown["actual_start"] - 3.0) < 1e-6, str(shown))
        check("t1 --lead-in show: every picture from there on",
              [h for _, h in framemd5_hashes(out1s, "0:v")] == [h for pts, h in in_hash if 90 <= pts < 210])
        with open(out1, "rb") as hidden, open(out1s, "rb") as visible:
            sizes = [len(f.read()) for f in (hidden, visible)]
        check("t1 both hold the same media", abs(sizes[0] - sizes[1]) < 100, str(sizes))

    # ---------- Test 2: ffmpeg -c copy comparison ----------
    ff_out = os.path.join(TD, "ffmpeg-3.2-7.0.mp4")
    if os.path.exists(ff_out):
        os.remove(ff_out)
    run(["ffmpeg", "-y", "-v", "error", "-ss", "3.2", "-i", src,
         "-t", "3.8", "-c", "copy", ff_out])
    pf = probe_json(ff_out)
    if pf:
        # ffmpeg copies up to five pictures behind the end.
        check("t2 ffmpeg-out video duration ~= ours (up to 0.17 more)",
              -0.01 <= pf["streams"][0]["duration"] - v["duration"] <= 0.17,
              f"ffmpeg={pf['streams'][0]['duration']} ours={v['duration']}")
        ff_vpk = packet_count(ff_out, "v:0")
        check("t2 ffmpeg video packets 120..123 (ffmpeg copy keeps boundary packets)",
              120 <= len(ff_vpk) <= 123, str(len(ff_vpk)))
    else:
        check("t2 ffmpeg output probeable", False)

    # ---------- Test 3: duration form ----------
    out3 = os.path.join(TD, "out-dur.mp4")
    if os.path.exists(out3):
        os.remove(out3)
    r = run([CUT, src, "--output", out3, "--start", "3.2", "--duration", "2.0"])
    rep3 = json.loads(r.stdout)
    check("t3 duration form actual_end ~= 5.2", abs(rep3["cut"]["actual_end"] - 5.2) < 0.04,
          str(rep3["cut"]["actual_end"]))

    # ---------- Test 4: dual audio keeps both tracks ----------
    out4 = os.path.join(TD, "out-dual.mp4")
    if os.path.exists(out4):
        os.remove(out4)
    r = run([CUT, dual, "--output", out4, "--start", "2.5", "--end", "6.0"])
    rep4 = json.loads(r.stdout)
    check("t4 dual exit 0", r.returncode == 0, r.stderr[:200])
    p4 = probe_json(out4)
    check("t4 dual streams == 3", len(p4["streams"]) == 3, str(len(p4["streams"])))
    check("t4 dual actual_start == 2.5", abs(rep4["cut"]["actual_start"] - 2.5) < 1e-6,
          str(rep4["cut"]["actual_start"]))
    a2 = packet_count(out4, "a:1")
    check("t4 second audio track has packets", len(a2) > 100, str(len(a2)))

    # ---------- Test 5: sample.mp4 (keyframes at 0 and 8.333) ----------
    out5 = os.path.join(TD, "out-sample.mp4")
    if os.path.exists(out5):
        os.remove(out5)
    r = run([CUT, os.path.join(ROOT, "tests/samples/sample.mp4"),
             "--output", out5, "--start", "1.0", "--end", "5.0"])
    check("t5 exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        rep5 = json.loads(r.stdout)
        check("t5 actual_start == 1.0, keyframe_before == 0.0",
              abs(rep5["cut"]["actual_start"] - 1.0) < 1e-6 and rep5["cut"]["keyframe_before"] == 0.0,
              str(rep5["cut"]))

    # ---------- Test 6: existing dual-audio fixture in tests/remux ----------
    out6 = os.path.join(TD, "out-remux-dual.mp4")
    if os.path.exists(out6):
        os.remove(out6)
    r = run([CUT, os.path.join(ROOT, "tests/remux/dual-audio.mp4"),
             "--output", out6, "--start", "1.0", "--end", "4.0"])
    check("t6 remux dual-audio exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        p6 = probe_json(out6)
        check("t6 streams == 3", len(p6["streams"]) == 3)

    # ---------- Test 7: subtitles from 1 to 4 and from 5 to 8 s ----------
    out7 = os.path.join(TD, "out-subs.mp4")
    if os.path.exists(out7):
        os.remove(out7)
    r = run([CUT, os.path.join(ROOT, "tests/remux/with-subs.mp4"), "--output", out7, "--start", "2.5", "--end", "6"])
    check("t7 subtitles exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        lines = run(["ffmpeg", "-v", "error", "-i", out7, "-map", "0:s", "-f", "srt", "-"]).stdout.split("\n")
        check("t7 subtitles end and begin where the input has them",
              [line for line in lines if line] == ["1", "00:00:00,000 --> 00:00:01,500", "Hello world",
                                                   "2", "00:00:02,500 --> 00:00:03,500", "Second line"], str(lines))

    # ---------- Error cases ----------
    def expect_err(name, args, category, code):
        outp = os.path.join(TD, "err-out.mp4")
        if os.path.exists(outp):
            os.remove(outp)
        try:
            r = run([CUT] + args, timeout=10)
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
        leftover = os.path.exists(outp)
        check(name, ok and not leftover, detail + (" LEFTOVER FILE!" if leftover else ""))

    expect_err("e1 start beyond duration",
               [src, "--output", os.path.join(TD, "err-out.mp4"), "--start", "20"],
               "invalid_argument", "range_out_of_bounds")
    expect_err("e2 end <= start",
               [src, "--output", os.path.join(TD, "err-out.mp4"),
                "--start", "5", "--end", "5"],
               "invalid_argument", "invalid_range")
    expect_err("e4 missing input",
               [os.path.join(TD, "nope.mp4"),
                "--output", os.path.join(TD, "err-out.mp4"), "--start", "1"],
               "io_error", "file_not_found")
    expect_err("e5 broken mp4",
               [os.path.join(ROOT, "tests/samples/broken.mp4"),
                "--output", os.path.join(TD, "err-out.mp4"), "--start", "0.5", "--end", "2"],
               "corrupt_file", "truncated")
    expect_err("e6 not media",
               [os.path.join(ROOT, "tests/samples/notmedia.txt"),
                "--output", os.path.join(TD, "err-out.mp4"), "--start", "0.5"],
               "unsupported_format", "unsupported_format")

    # usage errors -> exit 2
    r = run([CUT, src, "--output", os.path.join(TD, "x.mp4"),
             "--start", "1", "--end", "2", "--duration", "1"])
    check("e7 both --end and --duration -> exit 2", r.returncode == 2, str(r.returncode))
    r = run([CUT, src, "--output", os.path.join(TD, "x.mp4")])
    check("e8 missing --start -> exit 2", r.returncode == 2, str(r.returncode))
    r = run([CUT, src, "--output", os.path.join(TD, "x.mp4"), "--start", "1", "--lead-in", "drop"])
    check("e9 unknown --lead-in -> exit 2", r.returncode == 2, str(r.returncode))

    # ---------- formats ----------
    for fmt in ("xml", "csv"):
        outf = os.path.join(TD, f"out-fmt.{fmt}.mp4")
        if os.path.exists(outf):
            os.remove(outf)
        r = run([CUT, "--format", fmt, src, "--output", outf,
                 "--start", "3.2", "--end", "7.0"])
        check(f"fmt {fmt} exit 0 and mentions actual_start",
              r.returncode == 0 and "actual_start" in r.stdout and "hidden_before" in r.stdout and "3.000000" in r.stdout,
              r.stdout[:120].replace("\n", " "))

    # ---------- faststart off ----------
    out9 = os.path.join(TD, "out-nofs.mp4")
    if os.path.exists(out9):
        os.remove(out9)
    r = run([CUT, "--no-faststart", src, "--output", out9, "--start", "3.2", "--end", "7.0"])
    check("t9 --no-faststart exit 0", r.returncode == 0, r.stderr[:160])

    print()
    if FAILURES:
        print("FAILURES:", FAILURES)
        return 1
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
