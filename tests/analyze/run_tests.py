#!/usr/bin/env python3
"""Analyze v1 acceptance tests. Run from anywhere; paths are absolute.

Builds fixtures with Python (exact-sample WAV) and ffmpeg (MP4/MP3),
runs the `analyze` binary, and checks:
(a) the info section equals the probe binary's output,
(b) keyframe times against the known GOP structure of the fixture, also in
    files with B pictures, edit lists and fragments; `frame` and `cut` must
    find a key frame at each of the times,
(c) chapters against the FFMETADATA ground truth,
(d) the cross-checks required by the analyze spec section 16: for WAV,
    MP4(AAC) and MP3 inputs, analyze's silence segments must equal the
    standalone `silence` part's segments on the same samples (for MP4/MP3:
    on the WAV produced by the standalone `decode` part), sample-exact;
    analyze's loudness values must equal the standalone `loudness` part's
    values on the same WAV,
(e) the scenes section is always present and unavailable,
(f) unavailable conditions (no audio track, non-AAC audio in MP4),
(g) the structured-error / usage / --output surface.
"""
import ctypes
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import wave
import xml.etree.ElementTree as ET

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
ANA = os.path.join(ROOT, "target/release/analyze")
PROBE = os.path.join(ROOT, "target/release/probe")
DECODE = os.path.join(ROOT, "target/release/decode")
SIL = os.path.join(ROOT, "target/release/silence")
LOUD = os.path.join(ROOT, "target/release/loudness")
FRAME = os.path.join(ROOT, "target/release/frame")
CUT = os.path.join(ROOT, "target/release/cut")
TD = os.path.join(ROOT, "tests/analyze/work")
FAILURES = []


def run(cmd, timeout=300):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)


def check(name, cond, detail=""):
    status = "OK " if cond else "FAIL"
    print(f"[{status}] {name} {detail}")
    if not cond:
        FAILURES.append(name)


def analyze_json(path, extra=None):
    cmd = [ANA] + (extra or []) + [path]
    r = run(cmd)
    assert r.returncode == 0, f"analyze failed on {path}: {r.stderr}"
    return json.loads(r.stdout)


def make_wav(path):
    """48 kHz stereo s16, 6.0 s: sine 0-2 s, exact zeros 2-4.5 s, sine 4.5-6 s."""
    sr = 48000
    frames = 6 * sr
    with wave.open(path, "wb") as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(sr)
        buf = bytearray()
        for i in range(frames):
            t = i / sr
            if 2.0 <= t < 4.5:
                v = 0
            else:
                v = int(round(0.5 * 32767 * math.sin(2 * math.pi * 440.7 * t)))
            buf += struct.pack("<hh", v, v)
        w.writeframes(bytes(buf))


def main():
    shutil.rmtree(TD, ignore_errors=True)
    os.makedirs(TD, exist_ok=True)

    wav_path = os.path.join(TD, "audio.wav")
    make_wav(wav_path)

    av = os.path.join(TD, "av.mp4")
    r = run(["ffmpeg", "-y", "-v", "error",
             "-f", "lavfi", "-i", "testsrc2=duration=6:size=320x240:rate=30",
             "-i", wav_path,
             "-c:v", "libx264", "-g", "30",
             "-x264-params", "keyint=30:min-keyint=30:scenecut=0",
             "-c:a", "aac", "-shortest", av])
    assert r.returncode == 0, r.stderr

    meta = os.path.join(TD, "meta.txt")
    with open(meta, "w") as f:
        f.write(";FFMETADATA1\n")
        f.write("[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=5000\ntitle=Opening\n")
        f.write("[CHAPTER]\nTIMEBASE=1/1000\nSTART=5000\nEND=6000\ntitle=Main Part\n")
    chap = os.path.join(TD, "chap.mp4")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", av, "-i", meta,
             "-map_metadata", "1", "-codec", "copy", chap])
    assert r.returncode == 0, r.stderr

    mp3_path = os.path.join(TD, "audio.mp3")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", wav_path,
             "-c:a", "libmp3lame", "-q:a", "2", mp3_path])
    assert r.returncode == 0, r.stderr

    vonly = os.path.join(TD, "video_only.mp4")
    r = run(["ffmpeg", "-y", "-v", "error",
             "-f", "lavfi", "-i", "testsrc2=duration=3:size=320x240:rate=30",
             "-c:v", "libx264", "-g", "30",
             "-x264-params", "keyint=30:min-keyint=30:scenecut=0", vonly])
    assert r.returncode == 0, r.stderr

    mp3mp4 = os.path.join(TD, "mp3audio.mp4")
    r = run(["ffmpeg", "-y", "-v", "error",
             "-f", "lavfi", "-i", "testsrc2=duration=6:size=320x240:rate=30",
             "-i", wav_path, "-c:v", "libx264", "-g", "30",
             "-x264-params", "keyint=30:min-keyint=30:scenecut=0",
             "-c:a", "libmp3lame", "-shortest", mp3mp4])
    assert r.returncode == 0, r.stderr

    notmedia = os.path.join(TD, "notmedia.txt")
    with open(notmedia, "w") as f:
        f.write("this is not a media file\n")

    SCENES = {"status": "unavailable", "code": "decode_required",
              "message": "scene detection requires the video decode "
                         "foundation, which is not part of analyze v1"}

    # ---------- (a)+(d) WAV direct ----------
    rep = analyze_json(wav_path)
    pr = run([PROBE, wav_path])
    pj = json.loads(pr.stdout)
    check("wav: info == probe", rep["info"]["streams"] == pj["streams"]
          and rep["info"]["format"] == pj["format"])
    check("wav: verified", rep["verified"] is True)
    check("wav: scenes", rep["scenes"] == SCENES)
    sil = rep["silence"]
    check("wav: silence ok", sil["status"] == "ok")
    check("wav: silence stream/rate/ch/samples",
          sil["stream_index"] == 0 and sil["sample_rate"] == 48000
          and sil["channels"] == 2 and sil["samples"] == 288000)
    segs = [(s["start_sample"], s["end_sample"]) for s in sil["segments"]]
    check("wav: silence ground truth", segs == [(96000, 216000)], str(segs))
    sr = run([SIL, wav_path])
    sj = json.loads(sr.stdout)
    ssegs = [(s["start_sample"], s["end_sample"]) for s in sj["segments"]]
    check("wav: silence == silence part", segs == ssegs)
    lr = run([LOUD, wav_path])
    lj = json.loads(lr.stdout)
    check("wav: loudness == loudness part",
          rep["loudness"]["measurement"] == lj["measurement"],
          f'{rep["loudness"]["measurement"]} vs {lj["measurement"]}')
    cks = {c["name"]: c["ok"] for c in rep["checks"]}
    check("wav: checks", cks.get("audio_sample_count") is True
          and cks.get("silence_segments_rescan") is True, str(cks))
    check("wav: keyframes empty", rep["keyframes"] == {"status": "ok", "tracks": []})
    check("wav: chapters empty", rep["chapters"] == {"status": "ok", "chapters": []})

    # ---------- (b) MP4 keyframes + (d) AAC pipeline cross-check ----------
    rep = analyze_json(av)
    check("mp4: verified", rep["verified"] is True)
    check("mp4: scenes", rep["scenes"] == SCENES)
    kft = rep["keyframes"]["tracks"]
    check("mp4: one keyframe track", len(kft) == 1 and kft[0]["stream_index"] == 0,
          str(kft))
    times = kft[0]["times"] if kft else []
    check("mp4: keyframe times",
          len(times) == 6 and all(abs(t - i) < 1e-6 for i, t in enumerate(times)),
          str(times))
    cks = {c["name"]: c["ok"] for c in rep["checks"]}
    check("mp4: keyframes_rescan check", cks.get("keyframes_rescan") is True, str(cks))
    dec_wav = os.path.join(TD, "av-decoded.wav")
    r = run([DECODE, av, "--output", dec_wav])
    assert r.returncode == 0, r.stderr
    sr = run([SIL, dec_wav])
    sj = json.loads(sr.stdout)
    ssegs = [(s["start_sample"], s["end_sample"]) for s in sj["segments"]]
    asegs = [(s["start_sample"], s["end_sample"]) for s in rep["silence"]["segments"]]
    check("mp4: silence == decode+silence", asegs == ssegs,
          f"{asegs} vs {ssegs}")
    check("mp4: silence stream_index", rep["silence"]["stream_index"] == 1)
    lr = run([LOUD, dec_wav])
    lj = json.loads(lr.stdout)
    check("mp4: loudness == decode+loudness",
          rep["loudness"]["measurement"] == lj["measurement"])
    # decode shares its AAC decoder with analyze, so a defect in it does not
    # show above. The WAV that was encoded does not pass through any decoder.
    source = json.loads(run([LOUD, wav_path]).stdout)["measurement"]
    check("mp4: loudness is that of the source",
          abs(rep["loudness"]["measurement"]["integrated_lufs"]
              - source["integrated_lufs"]) <= 0.1,
          f"{rep['loudness']['measurement']} vs {source}")

    # ---------- (b2) the same tracks in a MOV file ----------
    mov = os.path.join(TD, "av.mov")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", av, "-c", "copy", mov])
    assert r.returncode == 0, r.stderr
    rep_mov = analyze_json(mov)
    check("mov: verified", rep_mov["verified"] is True)
    check("mov: loudness and silence are those of the mp4",
          rep_mov["loudness"] == rep["loudness"] and rep_mov["silence"] == rep["silence"],
          f"{rep_mov['loudness']} vs {rep['loudness']}")

    # ---------- (b3) keyframes as the movie shows them ----------
    # Ten pictures a second with B pictures, and a key frame every two seconds.
    ten = os.path.join(TD, "ten.mp4")
    r = run(["ffmpeg", "-y", "-v", "error",
             "-f", "lavfi", "-i", "testsrc2=duration=6:size=128x96:rate=10",
             "-c:v", "libx264", "-bf", "3",
             "-x264-params", "keyint=20:min-keyint=20:scenecut=0", ten])
    assert r.returncode == 0, r.stderr

    def copied(name, options, more=()):
        path = os.path.join(TD, name)
        r = run(["ffmpeg", "-y", "-v", "error", *options, "-i", ten, "-c", "copy", *more, path])
        assert r.returncode == 0, r.stderr
        return path

    def keyframes_at(name, path, expected):
        rep = analyze_json(path)
        track, = rep["keyframes"]["tracks"]
        check(f"{name}: keyframe times", track["times"] == expected and track["count"] == len(expected), str(track))
        check(f"{name}: keyframes_rescan check",
              [c for c in rep["checks"] if c["name"] == "keyframes_rescan"]
              == [{"name": "keyframes_rescan", "expected": str(len(expected)),
                   "actual": str(len(expected)), "ok": True}], str(rep["checks"]))
        r = run(["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "packet=flags", "-of", "csv=p=0", path])
        is_key = [flags.startswith("K") for flags in r.stdout.split()]
        for time in track["times"]:
            r = run([FRAME, "--time", f"{time:.6f}", "--overwrite", "--output", os.path.join(TD, "key.png"), path])
            shown = json.loads(r.stdout)["frame"] if r.returncode == 0 else {}
            found = shown.get("actual_time") == time and is_key[shown["sample_index"]]
            check(f"{name}: frame at {time} is this keyframe", found, "" if found else f"{shown} {r.stderr}")
            r = run([CUT, "--start", f"{time:.6f}", "--overwrite", "--output", os.path.join(TD, "key.mp4"), path])
            result = json.loads(r.stdout)["cut"] if r.returncode == 0 else {}
            begins = abs(result.get("actual_start", -1) - time) < 1e-6
            check(f"{name}: cut at {time} begins with it", begins, "" if begins else f"{result} {r.stderr}")

    keyframes_at("B pictures", ten, [0.0, 2.0, 4.0])
    # The movie begins within the sixth picture behind the second key frame.
    keyframes_at("cut within a group", copied("hidden.mp4", ["-ss", "2.55"]), [1.45])
    keyframes_at("cut at a keyframe", copied("at-key.mp4", ["-ss", "2"]), [0.0, 2.0])
    keyframes_at("late start", copied("late.mp4", ["-itsoffset", "1.25"], ["-copyts"]), [1.25, 3.25, 5.25])
    keyframes_at("fragments with B pictures",
                 copied("ten-fragments.mp4", [], ["-movflags", "frag_keyframe+delay_moov+default_base_moof"]),
                 [0.0, 2.0, 4.0])

    # ---------- (c) chapters ----------
    rep = analyze_json(chap)
    chs = rep["chapters"]
    check("chap: status ok", chs["status"] == "ok", str(chs))
    lst = chs.get("chapters", [])
    ok = (len(lst) == 2 and lst[0]["index"] == 0 and lst[0]["start"] == 0.0
          and abs(lst[0]["end"] - 5.0) < 1e-6 and lst[0]["title"] == "Opening"
          and lst[1]["index"] == 1 and abs(lst[1]["start"] - 5.0) < 1e-6
          and lst[1]["title"] == "Main Part"
          and abs(lst[1]["end"] - rep["info"]["format"]["duration"]) < 1e-6)
    check("chap: entries", ok, str(lst))

    # ---------- (d) MP3 pipeline cross-check ----------
    rep = analyze_json(mp3_path)
    check("mp3: verified", rep["verified"] is True)
    check("mp3: scenes", rep["scenes"] == SCENES)
    dec_wav = os.path.join(TD, "mp3-decoded.wav")
    r = run([DECODE, mp3_path, "--output", dec_wav])
    assert r.returncode == 0, r.stderr
    sr = run([SIL, dec_wav])
    sj = json.loads(sr.stdout)
    ssegs = [(s["start_sample"], s["end_sample"]) for s in sj["segments"]]
    asegs = [(s["start_sample"], s["end_sample"]) for s in rep["silence"]["segments"]]
    check("mp3: silence == decode+silence", asegs == ssegs,
          f"{asegs} vs {ssegs}")
    lr = run([LOUD, dec_wav])
    lj = json.loads(lr.stdout)
    check("mp3: loudness == decode+loudness",
          rep["loudness"]["measurement"] == lj["measurement"])

    # ---------- (d) joint stereo pipeline cross-check ----------
    joint = os.path.join(TD, "joint.m4a")
    r = run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i",
             "aevalsrc=0.3*sin(2*PI*220*t)|0.3*sin(2*PI*330*t):s=44100:d=2[tones];"
             "anoisesrc=c=white:a=0.08:sample_rate=44100:d=2:seed=11,highpass=f=2000,"
             "pan=stereo|c0=c0|c1=-0.6*c0[noise];[tones][noise]amix=inputs=2:normalize=0",
             "-c:a", "aac", "-aac_pns", "0", "-b:a", "64k", joint])
    assert r.returncode == 0, r.stderr
    rep = analyze_json(joint)
    dec_wav = os.path.join(TD, "joint-decoded.wav")
    r = run([DECODE, joint, "--output", dec_wav])
    assert r.returncode == 0, r.stderr
    lj = json.loads(run([LOUD, dec_wav]).stdout)
    check("joint stereo: loudness == decode+loudness",
          rep["loudness"]["measurement"] == lj["measurement"])

    # ---------- (d) files that are not one plain table or stream ----------
    def as_components(name, path):
        rep = analyze_json(path)
        dec_wav = path + ".decoded.wav"
        r = run([DECODE, path, "--output", dec_wav])
        assert r.returncode == 0, r.stderr
        count = json.loads(r.stdout)["decode"]["samples_per_channel"]
        check(f"{name}: number of samples", rep["silence"].get("samples") == count,
              f"{rep['silence'].get('samples')} vs {count}")
        silence = json.loads(run([SIL, dec_wav]).stdout)
        check(f"{name}: silence == decode+silence", rep["silence"].get("segments") == silence["segments"])
        loudness = json.loads(run([LOUD, dec_wav]).stdout)
        check(f"{name}: loudness == decode+loudness",
              rep["loudness"].get("measurement") == loudness["measurement"], str(rep["loudness"]))
        return rep

    fragments = os.path.join(TD, "fragments.mp4")
    r = run(["ffmpeg", "-y", "-v", "error", "-i", av, "-c", "copy", "-movflags",
             "frag_keyframe+empty_moov+default_base_moof+delay_moov", fragments])
    assert r.returncode == 0, r.stderr
    rep = as_components("fragments", fragments)
    plain = analyze_json(av)
    check("fragments: silence is that of the plain file",
          len(rep["silence"]["segments"]) == 1
          and rep["silence"]["segments"] == plain["silence"]["segments"], str(rep["silence"]))
    # The same packets, but the file states other times for the sound.
    def timed(name, times):
        path = os.path.join(TD, name)
        r = run(["ffmpeg", "-y", "-v", "error", "-i", av, "-c", "copy", "-bsf:a", f"setts={times}", path])
        assert r.returncode == 0, r.stderr
        return path

    rep = as_components("a gap of a second", timed("gap.mp4", "ts=TS+if(gte(N\\,60)\\,48000\\,0)"))
    check("a gap of a second: longer by it",
          rep["silence"]["samples"] == plain["silence"]["samples"] + 48000, str(rep["silence"]))
    # Two files in a row, each with a tag of 10 bytes and one of LAME.
    two = os.path.join(TD, "two.mp3")
    with open(mp3_path, "rb") as f:
        data = f.read()
    assert data[:3] == b"ID3"
    with open(two, "wb") as f:
        f.write(data * 2)
    rep = as_components("two mp3 files", two)
    check("two mp3 files: silence in both", len(rep["silence"]["segments"]) == 2
          and rep["silence"]["samples"] > 2 * 288000, str(rep["silence"]))

    # ---------- (f) unavailable conditions ----------
    # Three times as slow as its sample rate. decode writes nothing for it.
    rep = analyze_json(timed("slow.mp4", "ts=N*3072-1024"))
    check("times contradict the sound: unavailable",
          rep["silence"].get("code") == rep["loudness"].get("code") == "mismatch", str(rep["loudness"]))
    check("times contradict the sound: the other sections",
          rep["verified"] is True and rep["keyframes"] == plain["keyframes"]
          and [s["codec_name"] for s in rep["info"]["streams"]] == ["h264", "aac"])
    six = os.path.join(TD, "six.wav")
    with wave.open(six, "wb") as w:
        w.setparams((6, 2, 48000, 0, "NONE", ""))
        w.writeframes(bytes(12 * 4800))
    rep = analyze_json(six)
    check("six channels: unavailable", rep["info"]["streams"][0]["channels"] == 6
          and rep["silence"].get("code") == rep["loudness"].get("code") == "unsupported_format", str(rep["loudness"]))
    rep = analyze_json(vonly)
    check("video-only: silence unavailable",
          rep["silence"]["status"] == "unavailable"
          and rep["silence"]["code"] == "no_audio_track", str(rep["silence"]))
    check("video-only: loudness unavailable",
          rep["loudness"]["status"] == "unavailable"
          and rep["loudness"]["code"] == "no_audio_track")
    check("video-only: keyframes ok",
          rep["keyframes"]["status"] == "ok" and len(rep["keyframes"]["tracks"]) == 1)
    check("video-only: verified", rep["verified"] is True)

    # ---------- other sounds: what the WAV file of decode gives ----------
    deep = os.path.join(TD, "deep.aiff")
    real = os.path.join(TD, "real.mov")
    opus = os.path.join(TD, "opus.ogg")
    for path, coding in ((deep, "pcm_s24be"), (real, "pcm_f64le"), (opus, "libopus")):
        r = run(["ffmpeg", "-y", "-v", "error", "-i", wav_path, "-c:a", coding, path])
        assert r.returncode == 0, r.stderr
    for name, path in (("mp3 in mp4", mp3mp4), ("24 bits in aiff", deep), ("real numbers in mov", real)):
        r = run([DECODE, path, "--output", dec_wav, "--overwrite"])
        assert r.returncode == 0, r.stderr
        rep = analyze_json(path)
        sil, loud = json.loads(run([SIL, dec_wav]).stdout), json.loads(run([LOUD, dec_wav]).stdout)
        check(f"{name}: silence", [(s["start_sample"], s["end_sample"]) for s in rep["silence"]["segments"]]
              == [(s["start_sample"], s["end_sample"]) for s in sil["segments"]] != [], str(rep["silence"]))
        check(f"{name}: loudness", rep["loudness"]["measurement"] == loud["measurement"], str(rep["loudness"]))
    rep = analyze_json(opus)
    check("opus: unsupported_codec", rep["silence"]["status"] == "unavailable"
          and rep["silence"]["code"] == rep["loudness"]["code"] == "unsupported_codec", str(rep["silence"]))

    # ---------- determinism ----------
    r1 = run([ANA, av])
    r2 = run([ANA, av])
    check("determinism", r1.stdout == r2.stdout and r1.returncode == 0)

    # ---------- XML / CSV ----------
    r = run([ANA, "--format", "xml", av])
    check("xml: exit 0", r.returncode == 0, r.stderr)
    try:
        root = ET.fromstring(r.stdout)
        xml_ok = (root.tag == "analyze"
                  and root.get("verified") == "true")
    except ET.ParseError:
        xml_ok = False
    check("xml: well-formed, root analyze", xml_ok)
    check("xml: scenes", '<scenes status="unavailable" '
          'code="decode_required"' in r.stdout)
    r = run([ANA, "--format", "csv", wav_path])
    lines = r.stdout.rstrip("\n").split("\n")
    check("csv: exit 0", r.returncode == 0, r.stderr)
    check("csv: the head, then the input", lines[0].startswith("omva,analyze,") and lines[1].startswith("input,"))
    check("csv: stream row", any(l.startswith("stream,") for l in lines))
    check("csv: silence_parameters row",
          any(l.startswith("silence_parameters,0,48000,2,288000,") for l in lines))
    check("csv: segment row",
          any(l.startswith("segment,96000,216000,") for l in lines))
    check("csv: loudness row", any(l.startswith("loudness,0,") for l in lines))
    check("csv: scenes unavailable row",
          any(l.startswith("unavailable,scenes,decode_required,") for l in lines))
    check("csv: last row verified", lines[-1] == "verified,true")

    # ---------- (g) errors / usage / --output ----------
    r = run([ANA, os.path.join(TD, "missing.mp4")])
    e = json.loads(r.stderr) if r.stderr.strip() else {}
    check("err: file_not_found", r.returncode == 1
          and e.get("error", {}).get("code") == "file_not_found", r.stderr)
    r = run([ANA, notmedia])
    e = json.loads(r.stderr) if r.stderr.strip() else {}
    check("err: unsupported_format", r.returncode == 1
          and e.get("error", {}).get("code") == "unsupported_format", r.stderr)
    r = run([ANA])
    check("usage: no args", r.returncode == 2
          and json.loads(r.stderr)["error"]["details"]["usage"].startswith("analyze "), r.stderr)
    r = run([ANA, "--format", "yaml", wav_path])
    check("usage: bad format", r.returncode == 2)
    r = run([ANA, wav_path, wav_path])
    check("usage: two positionals", r.returncode == 2)
    outp = os.path.join(TD, "report.json")
    r = run([ANA, "--output", outp, wav_path])
    check("output: written, stdout empty",
          r.returncode == 0 and r.stdout == "" and os.path.exists(outp), r.stderr)
    with open(outp) as f:
        written = f.read()
    r2 = run([ANA, wav_path])
    check("output: content == stdout report", written == r2.stdout)
    r = run([ANA, "--output", outp, wav_path])
    e = json.loads(r.stderr) if r.stderr.strip() else {}
    check("output: exists without overwrite", r.returncode == 1
          and e.get("error", {}).get("code") == "output_exists", r.stderr)
    r = run([ANA, "--output", outp, "--overwrite", wav_path])
    check("output: overwrite ok", r.returncode == 0, r.stderr)
    if sys.platform == "linux":
        # A program that watches a folder usually waits for these two events.
        close_write, moved_to, nonblock = 0x8, 0x80, 0o4000
        libc = ctypes.CDLL(None)
        watch = libc.inotify_init1(nonblock)
        libc.inotify_add_watch(watch, TD.encode(), close_write | moved_to)
        for options in [], ["--overwrite"]:
            if not options:
                os.remove(outp)
            r = run([ANA, "--output", outp, *options, wav_path])
            events = os.read(watch, 65536)
            check(f"output: a program that watches the folder learns of it {options}",
                  r.returncode == 0 and b"report.json\0" in events, events)
        os.close(watch)
    r = run([ANA, "--output", wav_path, wav_path])
    e = json.loads(r.stderr) if r.stderr.strip() else {}
    check("output: output_is_input", r.returncode == 1
          and e.get("error", {}).get("code") == "output_is_input", r.stderr)

    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        return 1
    print("ALL PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
