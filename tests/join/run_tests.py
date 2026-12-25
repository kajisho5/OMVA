#!/usr/bin/env python3
"""Join v1 acceptance tests. Run from anywhere; paths are absolute."""
import json
import subprocess
import sys
import os

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
JOIN = os.path.join(ROOT, "target/release/join")
PROBE = os.path.join(ROOT, "target/release/probe")
TD = os.path.join(ROOT, "tests/join")
SRC = os.path.join(ROOT, "tests/cut/cut-src.mp4")
DUAL = os.path.join(ROOT, "tests/cut/cut-dual.mp4")
FAILURES = []


def run(cmd, timeout=30):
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
        hashes.append(parts[5])
    return hashes


def fresh(path):
    if os.path.exists(path):
        os.remove(path)
    return path


def main():
    seg_a = os.path.join(TD, "seg-a.mp4")
    seg_b = os.path.join(TD, "seg-b.mp4")

    # ---------- Test 1: join back two halves of cut-src ----------
    out1 = fresh(os.path.join(TD, "out-joinback.mp4"))
    r = run([JOIN, seg_a, seg_b, "--output", out1])
    check("t1 exit 0", r.returncode == 0, r.stderr[:300])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        print("   join report:", json.dumps(rep["join"]))
        check("t1 verified true", rep["verified"] is True)
        check("t1 all checks ok", all(c["ok"] for c in rep["checks"]),
              str([c["name"] for c in rep["checks"] if not c["ok"]]))
        check("t1 input_count == 2", rep["join"]["input_count"] == 2)
        check("t1 total_duration ~= 10.016", abs(rep["join"]["total_duration"] - 10.016) < 0.05,
              str(rep["join"]["total_duration"]))
        check("t1 inputs listed == 2", len(rep["inputs"]) == 2)

        p_out = probe_json(out1)
        f_out = ffprobe_json(out1)
        v, a = p_out["streams"][0], p_out["streams"][1]
        check("t1 probe format duration ~= 10.016",
              abs(p_out["format"]["duration"] - 10.016) <= 0.1, str(p_out["format"]["duration"]))
        check("t1 probe video duration ~= 9.934", abs(v["duration"] - 9.934) <= 0.1, str(v["duration"]))
        check("t1 probe audio duration ~= 10.016", abs(a["duration"] - 10.016) <= 0.1, str(a["duration"]))
        check("t1 ffprobe format duration ~= 10.016",
              abs(float(f_out["format"]["duration"]) - 10.016) <= 0.1, f_out["format"]["duration"])
        vpk = packet_count(out1, "v:0")
        check("t1 video packets == 300", len(vpk) == 300, str(len(vpk)))

        # framemd5: joined video == original cut-src video, frame for frame
        orig = framemd5_hashes(SRC, "0:v")
        joined = framemd5_hashes(out1, "0:v")
        check("t1 framemd5 joined == original (300 frames)",
              joined == orig, f"joined={len(joined)} orig={len(orig)}")

        # full decode must be error-free
        rd = run(["ffmpeg", "-v", "error", "-xerror", "-i", out1, "-f", "null", "-"], timeout=60)
        check("t1 full decode no errors", rd.returncode == 0 and rd.stderr == "", rd.stderr[:200])

    # ---------- Test 2: same file x3 ----------
    out2 = fresh(os.path.join(TD, "out-x3.mp4"))
    r = run([JOIN, SRC, SRC, SRC, "--output", out2])
    check("t2 exit 0", r.returncode == 0, r.stderr[:300])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        check("t2 verified true", rep["verified"] is True)
        check("t2 all checks ok", all(c["ok"] for c in rep["checks"]),
              str([c["name"] for c in rep["checks"] if not c["ok"]]))
        p2 = probe_json(out2)
        check("t2 format duration ~= 30.0", abs(p2["format"]["duration"] - 30.0) <= 0.15,
              str(p2["format"]["duration"]))
        check("t2 video packets == 900", len(packet_count(out2, "v:0")) == 900,
              str(len(packet_count(out2, "v:0"))))
        h = framemd5_hashes(out2, "0:v")
        orig = framemd5_hashes(SRC, "0:v")
        check("t2 framemd5 == orig x3", h == orig * 3, f"len={len(h)}")

    # ---------- Test 3: dual audio x2 ----------
    out3 = fresh(os.path.join(TD, "out-dual.mp4"))
    r = run([JOIN, DUAL, DUAL, "--output", out3])
    check("t3 exit 0", r.returncode == 0, r.stderr[:300])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        check("t3 verified true", rep["verified"] is True)
        check("t3 all checks ok", all(c["ok"] for c in rep["checks"]),
              str([c["name"] for c in rep["checks"] if not c["ok"]]))
        p3 = probe_json(out3)
        check("t3 streams == 3", len(p3["streams"]) == 3, str(len(p3["streams"])))
        check("t3 format duration ~= 20.0", abs(p3["format"]["duration"] - 20.0) <= 0.15,
              str(p3["format"]["duration"]))
        a2 = packet_count(out3, "a:1")
        check("t3 second audio track packets > 800", len(a2) > 800, str(len(a2)))

    # ---------- Test 4: ffmpeg concat comparison ----------
    listfile = os.path.join(TD, "concat-list.txt")
    with open(listfile, "w") as f:
        f.write(f"file '{seg_a}'\nfile '{seg_b}'\n")
    ff_out = fresh(os.path.join(TD, "ffmpeg-joinback.mp4"))
    run(["ffmpeg", "-y", "-v", "error", "-f", "concat", "-safe", "0",
         "-i", listfile, "-c", "copy", ff_out])
    pf = probe_json(ff_out)
    if pf and os.path.exists(out1):
        po = probe_json(out1)
        check("t4 ffmpeg concat format duration ~= ours (+/-0.15)",
              abs(pf["format"]["duration"] - po["format"]["duration"]) <= 0.15,
              f"ffmpeg={pf['format']['duration']} ours={po['format']['duration']}")
        check("t4 ffmpeg video packets == 300", len(packet_count(ff_out, "v:0")) == 300,
              str(len(packet_count(ff_out, "v:0"))))
    else:
        check("t4 ffmpeg concat output probeable", False)

    # ---------- Error cases ----------
    def expect_err(name, args, category, code, expect_exit=1):
        outp = os.path.join(TD, "err-out.mp4")
        if os.path.exists(outp):
            os.remove(outp)
        try:
            r = run([JOIN] + args, timeout=10)
        except subprocess.TimeoutExpired:
            check(name, False, "TIMEOUT (hang)")
            return
        ok = r.returncode == expect_exit
        detail = f"exit={r.returncode}"
        if expect_exit == 1:
            try:
                e = json.loads(r.stderr)["error"]
                ok = ok and e["category"] == category and e["code"] == code
                detail = f"{e['category']}/{e['code']}: {e['message'][:110]}"
            except Exception:
                ok = False
                detail = r.stderr[:160]
        leftover = os.path.exists(outp) or os.path.exists(outp + ".part")
        check(name, ok and not leftover, detail + (" LEFTOVER FILE!" if leftover else ""))

    EO = os.path.join(TD, "err-out.mp4")
    expect_err("e1 resolution mismatch",
               [SRC, os.path.join(TD, "diff-res.mp4"), "--output", EO],
               "invalid_argument", "incompatible_streams")
    expect_err("e2 codec mismatch",
               [SRC, os.path.join(TD, "diff-codec.mp4"), "--output", EO],
               "invalid_argument", "incompatible_streams")
    expect_err("e3 track count mismatch (no audio)",
               [SRC, os.path.join(TD, "no-audio.mp4"), "--output", EO],
               "invalid_argument", "incompatible_streams")
    expect_err("e4 sample rate mismatch",
               [SRC, os.path.join(TD, "diff-rate.mp4"), "--output", EO],
               "invalid_argument", "incompatible_streams")
    expect_err("e5 single input",
               [SRC, "--output", EO],
               "invalid_argument", "too_few_inputs")
    expect_err("e6 missing input",
               [SRC, os.path.join(TD, "nope.mp4"), "--output", EO],
               "io_error", "file_not_found")
    expect_err("e7 broken mp4 as second input",
               [SRC, os.path.join(ROOT, "tests/samples/broken.mp4"), "--output", EO],
               "corrupt_file", "truncated")
    expect_err("e8 only one input has subtitles",
               [SRC, os.path.join(ROOT, "tests/remux/with-subs.mp4"), "--output", EO],
               "invalid_argument", "incompatible_streams")
    expect_err("e9 not media",
               [SRC, os.path.join(ROOT, "tests/samples/notmedia.txt"), "--output", EO],
               "unsupported_format", "unsupported_format")
    expect_err("e10 output equals an input",
               [SRC, SRC, "--output", SRC],
               "io_error", "output_is_input")
    expect_err("e11 zero inputs -> usage exit 2",
               ["--output", EO], None, None, expect_exit=2)
    expect_err("e12 missing --output -> usage exit 2",
               [SRC, SRC], None, None, expect_exit=2)

    # ---------- formats ----------
    for fmt in ("xml", "csv"):
        outf = fresh(os.path.join(TD, f"out-fmt.{fmt}.mp4"))
        r = run([JOIN, "--format", fmt, seg_a, seg_b, "--output", outf])
        needle = "input_count" if fmt == "xml" else "join.input_count"
        check(f"fmt {fmt} exit 0 and mentions {needle}",
              r.returncode == 0 and needle in r.stdout,
              r.stdout[:120].replace("\n", " "))

    # ---------- faststart off ----------
    out9 = fresh(os.path.join(TD, "out-nofs.mp4"))
    r = run([JOIN, "--no-faststart", seg_a, seg_b, "--output", out9])
    check("t9 --no-faststart exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        rep9 = json.loads(r.stdout)
        check("t9 verified true", rep9["verified"] is True)

    print()
    if FAILURES:
        print("FAILURES:", FAILURES)
        return 1
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
