#!/usr/bin/env python3
"""probe conformance tests for spec 0.2 (the section 11 divergences).

Covers:
- 11.1: subtitle/data tracks are reported, codec_type from the handler
  (text/subt/sbtl -> subtitle, anything else -> data); codec_name is the
  raw fourcc for non-audio/video tracks.
  NOTE: ffmpeg writes the handler `sbtl` for mov_text subtitle tracks.
  `sbtl` is the subtitle-track handler defined in ISO/IEC 14496-12; the
  spec 5.3 table was corrected on 2026-12-05 to list it, so an
  ffmpeg-made subtitle track is reported with codec_type `subtitle`.
  The text/subt -> subtitle mapping itself is verified on byte-patched
  variants of the same fixture.
- 11.2: channels is the declared value, passed through with no rounding
  or substitution (0 and >64 included).
- 11.3: the XML root element is `omva`, not `ffprobe`.
- 11.4: QuickTime SoundDescription version 2 audio entries are read with
  the v2 layout (Float64 sample rate at +40, u32 channels at +48).
- 11.9: a sample rate that the entry cannot hold is read from the box that
  states it. The files are written by ffmpeg from a signal whose rate is
  known, not checked against another reader.
- 11.10: the objectTypeIndication is read from the descriptors in esds,
  also if an ES_ID in front of it looks like a tag.

Fixtures are generated at test time (ffmpeg, and a byte-level box builder
for the v2 fixture); no binary fixtures are stored in the repo.

Run: python3 tests/probe/run_tests.py   (expects target/release built)
"""
import json
import os
import struct
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
PROBE = os.path.join(ROOT, "target", "release", "probe")
SAMPLES = os.path.join(ROOT, "tests", "samples")

FAILURES = []


def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + (f"  [{detail}]" if detail and not cond else ""))
    if not cond:
        FAILURES.append(name)


def run(cmd):
    return subprocess.run(cmd, capture_output=True, text=True, timeout=120)


def probe_json(path):
    r = run([PROBE, path])
    assert r.returncode == 0, (path, r.stderr)
    return json.loads(r.stdout)


# ---------- QuickTime v2 fixture builder (see make_v2 notes in spec 11.4) ----------

def _box(typ, payload):
    return struct.pack(">I", 8 + len(payload)) + typ + payload


def _full(typ, version, payload):
    return _box(typ, bytes([version, 0, 0, 0]) + payload)


def _time_header(timescale, duration):
    body = struct.pack(">IIII", 0, 0, timescale, duration)
    body += b"\x00" * (100 - 4 - len(body))
    return body


def _audio_entry_v2(channels, rate):
    e = struct.pack(">I", 0)
    e += b"mp4a"
    e += b"\x00" * 6
    e += struct.pack(">H", 1)      # data reference index
    e += struct.pack(">H", 2)      # version = 2
    e += struct.pack(">H", 0)      # revision
    e += struct.pack(">I", 0)      # vendor
    e += struct.pack(">H", 3)      # always3
    e += struct.pack(">H", 16)     # always16
    e += struct.pack(">h", -2)     # alwaysMinus2
    e += struct.pack(">H", 0)      # always0
    e += struct.pack(">I", 65536)  # always65536
    e += struct.pack(">I", 72)     # sizeOfStructOnly
    e += struct.pack(">d", float(rate))
    e += struct.pack(">I", channels)
    e += struct.pack(">I", 0x7F000000)  # always7F000000
    e += struct.pack(">I", 0) * 4  # bits/channel, flags, bytes/packet, LPCM frames/packet
    assert len(e) == 72
    return struct.pack(">I", len(e)) + e[4:]


def make_v2_mp4(path, channels, rate):
    ftyp = _box(b"ftyp", b"isom" + struct.pack(">I", 0x200) + b"isomiso2mp41")
    mdat = _box(b"mdat", b"\x00" * 20000)
    mdat_content_off = len(ftyp) + 8
    stsd = _full(b"stsd", 0, struct.pack(">I", 1) + _audio_entry_v2(channels, rate))
    stts = _full(b"stts", 0, struct.pack(">I", 1) + struct.pack(">II", 100, 2048))
    stsz = _full(b"stsz", 0, struct.pack(">II", 0, 100) + struct.pack(">I", 200) * 100)
    stsc = _full(b"stsc", 0, struct.pack(">I", 1) + struct.pack(">III", 1, 100, 1))
    stco = _full(b"stco", 0, struct.pack(">I", 1) + struct.pack(">I", mdat_content_off))
    stbl = _box(b"stbl", stsd + stts + stsz + stsc + stco)
    minf = _box(b"minf", _full(b"smhd", 0, struct.pack(">HH", 0, 0)) + stbl)
    hdlr = _full(b"hdlr", 0, struct.pack(">I", 0) + b"soun" + b"\x00" * 12 + b"SoundHandle\x00")
    # Not the sample rate, so that a reader that takes it from here is noticed.
    mdia = _box(b"mdia", _full(b"mdhd", 0, _time_header(rate * 2, 204800)) + hdlr + minf)
    tkhd_body = struct.pack(">II", 0, 0) + struct.pack(">I", 1) + struct.pack(">I", 0)
    tkhd_body += struct.pack(">I", 10000) + b"\x00" * 8 + struct.pack(">hhhh", 0, 0, 0, 0)
    tkhd_body += b"\x00" * 36 + struct.pack(">II", 0, 0)
    trak = _box(b"trak", _full(b"tkhd", 0, tkhd_body) + mdia)
    moov = _box(b"moov", _full(b"mvhd", 0, _time_header(1000, 10000)) + trak)
    with open(path, "wb") as f:
        f.write(ftyp + mdat + moov)


def _patch_handler(src_path, dst_path, new_handler):
    """Rewrite the subtitle track's hdlr handler type (sbtl -> new_handler)."""
    data = bytearray(open(src_path, "rb").read())
    pos = 0
    patched = False
    while True:
        i = data.find(b"hdlr", pos)
        if i < 0:
            break
        content = i + 4
        if data[content + 8:content + 12] == b"sbtl":
            data[content + 8:content + 12] = new_handler
            patched = True
            break
        pos = i + 4
    assert patched, "sbtl hdlr not found"
    with open(dst_path, "wb") as f:
        f.write(data)


# ---------- individual test groups ----------

def test_subtitle_track(tmp):
    srt = os.path.join(tmp, "subs.srt")
    with open(srt, "w") as f:
        f.write("1\n00:00:00,000 --> 00:00:01,000\nHello\n\n"
                "2\n00:00:01,000 --> 00:00:02,000\nWorld\n")
    out = os.path.join(tmp, "with_subs.mp4")
    r = run(["ffmpeg", "-y", "-v", "error",
             "-f", "lavfi", "-i", "testsrc=duration=2:size=320x240:rate=10",
             "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
             "-i", srt,
             "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-c:s", "mov_text",
             "-shortest", out])
    check("subs: ffmpeg fixture built", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return
    rep = probe_json(out)
    streams = rep["streams"]
    check("subs: 3 streams reported (none dropped)", len(streams) == 3, str(len(streams)))
    if len(streams) != 3:
        return
    check("subs: stream0 is video", streams[0]["codec_type"] == "video", str(streams[0]))
    check("subs: stream1 is audio", streams[1]["codec_type"] == "audio", str(streams[1]))
    sub = streams[2]
    check("subs: stream2 codec_name is fourcc tx3g", sub["codec_name"] == "tx3g", str(sub))
    # ffmpeg writes handler 'sbtl' for mov_text tracks; 'sbtl' is the
    # subtitle handler of ISO/IEC 14496-12 and the spec 5.3 table (as
    # corrected on 2026-12-05) maps it to subtitle.
    check("subs: sbtl track reported as subtitle (spec 5.3 table)",
          sub["codec_type"] == "subtitle", str(sub))
    check("subs: non-av track has no width/sample_rate/channels",
          "width" not in sub and "sample_rate" not in sub and "channels" not in sub, str(sub))
    check("subs: stream2 index is 2", sub["index"] == 2, str(sub))

    # Byte-patch the hdlr handler sbtl -> text / subt to verify the spec
    # 5.3 mapping itself.
    for handler in (b"text", b"subt"):
        patched = os.path.join(tmp, f"subs_{handler.decode()}.mp4")
        _patch_handler(out, patched, handler)
        rep = probe_json(patched)
        sub = rep["streams"][2]
        check(f"subs: handler {handler.decode()} -> subtitle",
              sub["codec_type"] == "subtitle", str(sub))
        check(f"subs: handler {handler.decode()} keeps codec_name tx3g",
              sub["codec_name"] == "tx3g", str(sub))

    text_mp4 = os.path.join(tmp, "subs_text.mp4")
    r = run([PROBE, "--format", "xml", text_mp4])
    check("subs: xml carries subtitle stream",
          'codec_type="subtitle"' in r.stdout and 'codec_name="tx3g"' in r.stdout,
          r.stdout[:200])
    r = run([PROBE, "--format", "csv", text_mp4])
    rows = [ln for ln in r.stdout.splitlines() if ln.startswith("stream,")]
    check("subs: csv has 3 stream rows", len(rows) == 3, str(len(rows)))
    if len(rows) == 3:
        check("subs: csv row 3 is subtitle", ",subtitle," in rows[2], rows[2])


def test_xml_root(tmp):
    sample = os.path.join(SAMPLES, "sample.mp4")
    r = run([PROBE, "--format", "xml", sample])
    check("xml: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    lines = r.stdout.splitlines()
    check("xml: root element is omva",
          len(lines) >= 2 and lines[1] == "<omva>", lines[1] if len(lines) > 1 else r.stdout[:80])
    check("xml: closing root is /omva", r.stdout.rstrip().endswith("</omva>"), r.stdout[-40:])
    check("xml: no ffprobe element", "ffprobe" not in r.stdout)


def _patch_channels(src_path, dst_path, value):
    data = bytearray(open(src_path, "rb").read())
    i = data.find(b"stsd")
    j = data.find(b"mp4a", i)
    assert i >= 0 and j >= 0, "stsd/mp4a not found"
    entry = j - 4
    data[entry + 24:entry + 26] = struct.pack(">H", value)
    with open(dst_path, "wb") as f:
        f.write(data)


def test_channels(tmp):
    m4a = os.path.join(tmp, "ch.m4a")
    r = run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi",
             "-i", "sine=frequency=440:duration=1", "-ac", "2", "-c:a", "aac", m4a])
    check("ch: stereo fixture built", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return
    rep = probe_json(m4a)
    check("ch: stereo reports 2", rep["streams"][0].get("channels") == 2, str(rep["streams"][0]))

    p0 = os.path.join(tmp, "ch0.m4a")
    _patch_channels(m4a, p0, 0)
    rep = probe_json(p0)
    check("ch: declared 0 passed through (11.2)",
          rep["streams"][0].get("channels") == 0, str(rep["streams"][0]))

    p100 = os.path.join(tmp, "ch100.m4a")
    _patch_channels(m4a, p100, 100)
    rep = probe_json(p100)
    check("ch: declared 100 passed through (11.2)",
          rep["streams"][0].get("channels") == 100, str(rep["streams"][0]))

    m51 = os.path.join(tmp, "ch51.m4a")
    r = run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi",
             "-i", "sine=frequency=440:duration=1", "-ac", "6", "-c:a", "aac", m51])
    check("ch: 5.1 fixture built", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode == 0:
        rep = probe_json(m51)
        check("ch: 5.1 reports 6", rep["streams"][0].get("channels") == 6, str(rep["streams"][0]))


def test_qt_v2(tmp):
    for channels, rate in ((6, 48000), (2, 44100)):
        path = os.path.join(tmp, f"qt2_{channels}_{rate}.mp4")
        make_v2_mp4(path, channels, rate)
        rep = probe_json(path)
        s = rep["streams"][0]
        check(f"qtv2 {channels}ch/{rate}: codec_type audio", s["codec_type"] == "audio", str(s))
        check(f"qtv2 {channels}ch/{rate}: channels from v2 layout",
              s.get("channels") == channels, str(s))
        check(f"qtv2 {channels}ch/{rate}: sample_rate from Float64",
              s.get("sample_rate") == rate, str(s))


def test_sample_rates(tmp):
    for codec, ext, rates in [
            ("aac", "mp4", (48000, 88200, 96000)), ("aac", "mov", (48000, 88200, 96000)),
            ("flac", "mp4", (48000, 88200, 192000)),
            ("alac", "m4a", (48000, 96000, 176400)), ("alac", "mov", (48000, 96000)),
            ("pcm_s16le", "mp4", (48000, 96000)), ("pcm_s24le", "mov", (48000, 96000, 192000)),
            ("truehd", "mp4", (48000, 96000))]:
        for rate in rates:
            name = f"rate: {codec} in {ext} at {rate}"
            path = os.path.join(tmp, f"{codec}-{rate}.{ext}")
            r = run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi",
                     "-i", f"sine=frequency=440:sample_rate={rate}:duration=0.5",
                     "-ac", "2", "-c:a", codec, "-strict", "-2", path])
            if r.returncode != 0:
                check(f"{name}: fixture built", False, r.stderr.strip()[:200])
                continue
            s = probe_json(path)["streams"][0]
            check(name, (s.get("sample_rate"), s.get("channels")) == (rate, 2), str(s))


def test_object_type(tmp):
    # ffmpeg writes the number of the track into the ES_ID. 4 is also the
    # tag of the descriptor that holds the objectTypeIndication.
    path = os.path.join(tmp, "five_tracks.mp4")
    cmd = ["ffmpeg", "-y", "-v", "error"]
    for f in range(5):
        cmd += ["-f", "lavfi", "-i", f"sine=frequency={440 + 110 * f}:sample_rate=48000:duration=0.5"]
    for f in range(5):
        cmd += ["-map", str(f)]
    r = run(cmd + ["-c:a", "aac", "-c:a:3", "libmp3lame", path])
    check("esds: fixture built", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode == 0:
        names = [s["codec_name"] for s in probe_json(path)["streams"]]
        check("esds: the fourth track is mp3", names == ["aac", "aac", "aac", "mp3", "aac"], str(names))


def main():
    with tempfile.TemporaryDirectory() as tmp:
        test_subtitle_track(tmp)
        test_xml_root(tmp)
        test_channels(tmp)
        test_qt_v2(tmp)
        test_sample_rates(tmp)
        test_object_type(tmp)

    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        return 1
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
