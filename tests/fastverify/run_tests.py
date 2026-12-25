#!/usr/bin/env python3
"""fastverify acceptance tests: single-pass verification digests and
one-round-trip-fixable error details (details field / report keyframes).

Run: python3 tests/fastverify/run_tests.py   (expects target/release built)
"""
import json
import os
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
REL = os.path.join(ROOT, "target", "release")
REMUX = os.path.join(REL, "remux")
CUT = os.path.join(REL, "cut")
EXTRACT = os.path.join(REL, "extract")
JOIN = os.path.join(REL, "join")
DUAL = os.path.join(ROOT, "tests", "remux", "dual-audio.mp4")
SUBS = os.path.join(ROOT, "tests", "remux", "with-subs.mp4")
CUTSRC = os.path.join(ROOT, "tests", "cut", "cut-src.mp4")
FAILURES = []


def run(cmd, timeout=30):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)


def check(name, cond, detail=""):
    status = "OK " if cond else "FAIL"
    print(f"[{status}] {name} {detail}")
    if not cond:
        FAILURES.append(name)


def err_details(r):
    return json.loads(r.stderr)["error"]


def gen(path, *args):
    run(["ffmpeg", "-y", "-v", "error"] + list(args) + [path], timeout=60)


def checks_by_name(rep):
    return {c["name"]: c for c in rep["checks"]}


def main():
    td = tempfile.mkdtemp(prefix="fv-tests-")

    # ---------- remux: digest checks present and ok ----------
    out = os.path.join(td, "r.mp4")
    r = run([REMUX, DUAL, "--output", out])
    check("remux exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        ch = checks_by_name(rep)
        check("remux verified", rep["verified"] is True)
        for nm in ("track0.payload_digest", "track1.payload_digest",
                   "track2.payload_digest", "mdat_payload_size"):
            check(f"remux check {nm} ok", nm in ch and ch[nm]["ok"],
                  str(ch.get(nm)))
        check("remux digest is 128-bit hex",
              len(ch["track0.payload_digest"]["expected"]) == 32)

    # ---------- remux: the fourth track is AAC ----------
    # Its ES_ID is 4, which is also the tag of the descriptor that holds the
    # object type.
    four = os.path.join(td, "four.mp4")
    gen(four, *[a for f in (440, 550, 660, 880) for a in
                ("-f", "lavfi", "-i", f"sine=frequency={f}:duration=1")],
        "-map", "0", "-map", "1", "-map", "2", "-map", "3", "-c:a", "aac")
    r = run([REMUX, four, "--output", os.path.join(td, "four-out.mp4")])
    check("remux four aac tracks exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        check("remux four aac tracks verified", json.loads(r.stdout)["verified"] is True)

    # ---------- remux: unsupported_track_type details ----------
    # A track that describes the packets of a stream refers to other samples.
    hinted = os.path.join(td, "hinted.mp4")
    with open(SUBS, "rb") as f, open(hinted, "wb") as g:
        data = f.read()
        at = data.index(b"sbtl", data.index(b"tx3g") - 1000)
        g.write(data[:at] + b"hint" + data[at + 4:])
    r = run([REMUX, hinted, "--output", os.path.join(td, "x.mp4")])
    check("remux subs exit 1", r.returncode == 1, str(r.returncode))
    if r.returncode == 1:
        e = err_details(r)
        check("remux subs code", e["code"] == "unsupported_track_type")
        det = e.get("details") or {}
        tracks = det.get("tracks") or []
        check("remux details has 3 tracks", len(tracks) == 3, str(det)[:200])
        if len(tracks) == 3:
            check("remux details track0 video/h264",
                  tracks[0]["codec_type"] == "video"
                  and tracks[0]["codec_name"] == "h264", str(tracks[0]))
            check("remux details track2 hint", tracks[2]["handler"] == "hint", str(tracks[2]))

    # ---------- extract: digest checks ----------
    out = os.path.join(td, "e.m4a")
    r = run([EXTRACT, DUAL, "--output", out])
    check("extract exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        ch = checks_by_name(rep)
        check("extract check track0.payload_digest ok",
              ch.get("track0.payload_digest", {}).get("ok") is True, str(ch.get("track0.payload_digest")))
        check("extract check mdat_payload_size ok",
              ch.get("mdat_payload_size", {}).get("ok") is True, str(ch.get("mdat_payload_size")))

    # ---------- extract: track_out_of_range details ----------
    r = run([EXTRACT, DUAL, "--track", "3", "--output", os.path.join(td, "x.m4a")])
    check("extract track3 exit 1", r.returncode == 1, str(r.returncode))
    if r.returncode == 1:
        e = err_details(r)
        check("extract code track_out_of_range", e["code"] == "track_out_of_range")
        det = e.get("details") or {}
        check("extract details requested/count",
              det.get("requested_track") == 3 and det.get("audio_track_count") == 2,
              str(det)[:200])
        avail = det.get("available_tracks") or []
        check("extract details available_tracks len 2", len(avail) == 2, str(avail))
        if len(avail) == 2:
            check("extract avail[0] fields",
                  avail[0]["track"] == 1 and avail[0]["stream_index"] == 1
                  and avail[0]["codec_name"] == "aac"
                  and isinstance(avail[0]["channels"], int), str(avail[0]))
            check("extract avail[1] fields",
                  avail[1]["track"] == 2 and avail[1]["stream_index"] == 2,
                  str(avail[1]))

    # ---------- join fixtures ----------
    base = os.path.join(td, "base.mp4")
    gen(base, "-f", "lavfi", "-i", "testsrc=size=320x240:rate=10:duration=2",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-ar", "44100", "-shortest")
    dres = os.path.join(td, "diff-res.mp4")
    gen(dres, "-f", "lavfi", "-i", "testsrc=size=640x480:rate=10:duration=2",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-ar", "44100", "-shortest")
    drate = os.path.join(td, "diff-rate.mp4")
    gen(drate, "-f", "lavfi", "-i", "testsrc=size=320x240:rate=10:duration=2",
        "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-ar", "48000", "-shortest")

    # ---------- join: success digest checks ----------
    out = os.path.join(td, "j.mp4")
    r = run([JOIN, base, base, "--output", out])
    check("join exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        ch = checks_by_name(rep)
        check("join check stream[0].payload_digest ok",
              ch.get("stream[0].payload_digest", {}).get("ok") is True,
              str(ch.get("stream[0].payload_digest")))
        check("join check stream[1].payload_digest ok",
              ch.get("stream[1].payload_digest", {}).get("ok") is True,
              str(ch.get("stream[1].payload_digest")))
        check("join check mdat_payload_size ok",
              ch.get("mdat_payload_size", {}).get("ok") is True,
              str(ch.get("mdat_payload_size")))

    # ---------- join: incompatible_streams details (resolution) ----------
    r = run([JOIN, base, dres, "--output", os.path.join(td, "x.mp4")])
    check("join diff-res exit 1", r.returncode == 1, str(r.returncode))
    if r.returncode == 1:
        e = err_details(r)
        check("join diff-res code", e["code"] == "incompatible_streams")
        det = e.get("details") or {}
        check("join diff-res field stsd", det.get("field") == "stsd", str(det)[:240])
        check("join diff-res widths",
              (det.get("input0") or {}).get("width") == 320
              and (det.get("input") or {}).get("width") == 640, str(det)[:240])

    # ---------- join: incompatible_streams details (sample rate) ----------
    r = run([JOIN, base, drate, "--output", os.path.join(td, "x.mp4")])
    check("join diff-rate exit 1", r.returncode == 1, str(r.returncode))
    if r.returncode == 1:
        e = err_details(r)
        det = e.get("details") or {}
        # The checker reaches the audio track's timescale (= sample rate) first;
        # either that field or the stsd field must carry both actual rates.
        if det.get("field") == "timescale":
            rates_ok = (det.get("input0_value") == 44100
                        and det.get("input_value") == 48000)
        else:
            rates_ok = ((det.get("input0") or {}).get("sample_rate") == 44100
                        and (det.get("input") or {}).get("sample_rate") == 48000)
        check("join diff-rate field carries values",
              det.get("field") in ("timescale", "stsd"), str(det)[:240])
        check("join diff-rate rates", rates_ok, str(det)[:240])

    # ---------- join: too_few_inputs details ----------
    r = run([JOIN, base, "--output", os.path.join(td, "x.mp4")])
    check("join single exit 1", r.returncode == 1, str(r.returncode))
    if r.returncode == 1:
        e = err_details(r)
        det = e.get("details") or {}
        check("join too_few details",
              e["code"] == "too_few_inputs"
              and det.get("inputs_provided") == 1
              and det.get("inputs_required") == 2, str(det))

    # ---------- cut: report keyframes + digest checks ----------
    out = os.path.join(td, "c.mp4")
    r = run([CUT, CUTSRC, "--output", out, "--start", "3.2", "--end", "7.0"])
    check("cut exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        rep = json.loads(r.stdout)
        cu = rep["cut"]
        check("cut keyframe_before == 3.0", cu.get("keyframe_before") == 3.0,
              str(cu))
        check("cut keyframe_after == 4.0", cu.get("keyframe_after") == 4.0,
              str(cu))
        check("cut actual_start == 3.2", cu.get("actual_start") == 3.2, str(cu))
        ch = checks_by_name(rep)
        check("cut check stream[0].payload_digest ok",
              ch.get("stream[0].payload_digest", {}).get("ok") is True,
              str(ch.get("stream[0].payload_digest")))
        check("cut check mdat_payload_size ok",
              ch.get("mdat_payload_size", {}).get("ok") is True,
              str(ch.get("mdat_payload_size")))

    # cut XML + CSV carry keyframes too
    outx = os.path.join(td, "c.xml.mp4")
    r = run([CUT, "--format", "xml", CUTSRC, "--output", outx,
             "--start", "3.2", "--end", "7.0"])
    check("cut xml exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        check("cut xml has keyframe attrs",
              'keyframe_before="3.000000"' in r.stdout
              and 'keyframe_after="4.000000"' in r.stdout, r.stdout[:400])
    outc = os.path.join(td, "c.csv.mp4")
    r = run([CUT, "--format", "csv", CUTSRC, "--output", outc,
             "--start", "3.2", "--end", "7.0"])
    check("cut csv exit 0", r.returncode == 0, r.stderr[:200])
    if r.returncode == 0:
        check("cut csv has keyframe rows",
              "cut.keyframe_before,3.000000" in r.stdout
              and "cut.keyframe_after,4.000000" in r.stdout, r.stdout[:400])

    # ---------- cut: range_out_of_bounds details ----------
    r = run([CUT, CUTSRC, "--output", os.path.join(td, "x.mp4"), "--start", "20"])
    check("cut start20 exit 1", r.returncode == 1, str(r.returncode))
    if r.returncode == 1:
        e = err_details(r)
        det = e.get("details") or {}
        check("cut start20 code", e["code"] == "range_out_of_bounds")
        check("cut start20 details",
              det.get("requested_start") == 20
              and isinstance(det.get("input_duration"), (int, float))
              and det.get("valid_end") == det.get("input_duration")
              and det.get("valid_start") == 0, str(det)[:240])

    # ---------- cut: invalid_range details ----------
    r = run([CUT, CUTSRC, "--output", os.path.join(td, "x.mp4"),
             "--start", "5", "--end", "4"])
    check("cut end<start exit 1", r.returncode == 1, str(r.returncode))
    if r.returncode == 1:
        e = err_details(r)
        det = e.get("details") or {}
        check("cut invalid_range code", e["code"] == "invalid_range")
        check("cut invalid_range details",
              det.get("requested_start") == 5 and det.get("requested_end") == 4
              and isinstance(det.get("input_duration"), (int, float)),
              str(det)[:240])

    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        return 1
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
