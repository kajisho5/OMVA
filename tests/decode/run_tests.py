#!/usr/bin/env python3
"""Decode acceptance tests. Run from anywhere; paths are absolute.

Generates known-signal AAC fixtures with ffmpeg, decodes them with the
`decode` binary and with ffmpeg, and compares the PCM: channel count,
sample rate and sample count must match exactly; per-sample error is
reported and must stay within the stated tolerance (deterministic
fixtures: max <= 64 LSB, RMS <= 2 LSB; PNS-bearing fixtures are compared
by the energy per frame and per frequency band instead, because PNS noise
is not reproducible sample-by-sample by design).

Which samples are in the output, and where, is not compared with ffmpeg: it
drops pauses without a message. The expected samples are those of the frames
of the file, placed as its altered tables state.
"""
import cmath
import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import wave
import xml.etree.ElementTree as ET

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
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
    check(f"{name}: every written sample compared", rep["checks"][-2] == {
        "name": "mismatched_samples", "expected": "0", "actual": "0", "ok": True}
        and rep["checks"][-1]["name"] == "data_digest", json.dumps(rep["checks"][-2:]))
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


def fft(x):
    if len(x) == 1:
        return x
    even, odd = fft(x[::2]), fft(x[1::2])
    odd = [cmath.exp(-2j * math.pi * k / len(x)) * v for k, v in enumerate(odd)]
    return [a + b for a, b in zip(even, odd)] + [a - b for a, b in zip(even, odd)]


def band_levels(x, bands=16, size=1024):
    """Mean level in dB of each of `bands` equal parts of the spectrum."""
    window = [0.5 - 0.5 * math.cos(2 * math.pi * (i + 0.5) / size) for i in range(size)]
    power = [0.0] * bands
    for start in range(0, len(x) - size + 1, size):
        spectrum = fft([v * w for v, w in zip(x[start:start + size], window)])
        for k in range(size // 2):
            power[k * bands * 2 // size] += abs(spectrum[k]) ** 2
    return [10 * math.log10(p + 1) for p in power]


def compare_energy(name, src, ref):
    """PNS-bearing mono fixture: compare the energy instead of the samples.

    One step of the noise energy in the bitstream is 1.5 dB, 19 % of the
    amplitude. Two correct decoders differ by up to 6 % in the RMS of a frame
    and up to 0.4 dB in a band, because their random values differ.
    """
    out = src + ".ours.wav"
    r = run([DEC, src, "--output", out])
    check(f"{name}: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    if r.returncode != 0:
        return
    c1, s1, a = read_wav(ref)
    c2, s2, b = read_wav(out)
    check(f"{name}: channels/rate/count exact",
          (c1, s1, len(a)) == (c2, s2, len(b)))
    check(f"{name}: samples differ, so there is noise in the file",
          max(abs(x - y) for x, y in zip(a, b)) > 64)
    rms = lambda x: math.sqrt(sum(v * v for v in x) / len(x))
    frames = [(rms(a[i:i + 1024]), rms(b[i:i + 1024]))
              for i in range(0, len(a) - 1023, 1024)]
    check(f"{name}: no frame is near silence", min(x for x, _ in frames) > 100)
    frame = max(abs(x - y) / x for x, y in frames)
    band = max(abs(x - y) for x, y in zip(band_levels(a), band_levels(b)))
    print(f"       {name}: worst per-frame RMS rel.diff = {frame:.4f}, worst band {band:.2f} dB")
    check(f"{name}: frame RMS within 15%", frame <= 0.15, f"worst={frame:.4f}")
    check(f"{name}: band levels within 0.75 dB", band <= 0.75, f"worst={band:.2f}")


def gen_joint_stereo(tmp, name, lavfi, tool, extra):
    """Stereo fixture that uses the given joint stereo tool of the encoder."""
    src, ref = gen_fixture(tmp, name, lavfi, ["-aac_pns", "0"] + extra, 2)
    without, _ = gen_fixture(tmp, name + "_without", lavfi,
                             ["-aac_pns", "0", tool, "0"] + extra, 2)
    with open(src, "rb") as f, open(without, "rb") as g:
        check(f"{name}: the file uses {tool}", f.read() != g.read())
    return src, ref


def alter_edit_list(src, dst, movie_timescale=None, edit=None, rate=0x10000):
    """Copy an MP4 file with one version 0 edit list entry and replace the
    movie timescale and (segment_duration, media_time), or remove the list."""
    with open(src, "rb") as f:
        d = bytearray(f.read())
    moov = d.rindex(b"moov")
    elst, mvhd = d.index(b"elst", moov) + 4, d.index(b"mvhd", moov) + 4
    assert d[elst:elst + 8] == struct.pack(">II", 0, 1) and d[mvhd] == 0
    if edit is None:
        d[elst - 4:elst] = b"free"
    else:
        d[mvhd + 12:mvhd + 16] = struct.pack(">I", movie_timescale)
        d[elst + 8:elst + 20] = struct.pack(">IiI", *edit, rate)
    with open(dst, "wb") as f:
        f.write(d)
    return dst


def presented_part(tmp, src):
    """The output is the part of the decoded frames that the file presents."""
    def decode(name, **change):
        r = run([DEC, alter_edit_list(src, os.path.join(tmp, name + ".m4a"), **change),
                 "--output", os.path.join(tmp, name + ".wav")])
        return r, os.path.join(tmp, name + ".wav")

    r, path = decode("no_edit_list")
    check("edit list removed: exit 0", r.returncode == 0, r.stderr.strip()[:200])
    everything = read_wav(path)[2]
    n = len(everything)
    # The end lies less than 1 ms before the end of the media.
    almost = (n - 1024) * 1000 // 44100
    assert almost * 44100 != (n - 1024) * 1000
    for name, scale, edit, start, end in [
            ("inside the media", 44100, (10000, 5000), 5000, 15000),
            ("in milliseconds", 1000, (250, 1024), 1024, 1024 + 11025),
            ("without a duration", 44100, (0, 1024), 1024, n),
            # More than the 0.05 s that the duration checks allow.
            ("without a duration, late", 44100, (0, 9000), 9000, n),
            ("beyond the media", 44100, (n, 1024), 1024, n),
            ("less than one unit before the end", 1000, (almost, 1024), 1024, n)]:
        r, path = decode("edit_" + name.replace(" ", "_"), movie_timescale=scale, edit=edit)
        ok = r.returncode == 0
        check(f"edit list {name}: exit 0", ok, r.stderr.strip()[:200])
        if ok:
            d = json.loads(r.stdout)["decode"]
            check(f"edit list {name}: exactly the presented samples",
                  read_wav(path)[2] == everything[start:end])
            check(f"edit list {name}: both ends are reported",
                  (d["priming_samples"], d["trailing_samples"]) == (start, n - end), str(d))
    double = alter_edit_list(src, os.path.join(tmp, "double.m4a"), 44100, (10000, 1024), rate=0x20000)
    expect_error("edit list at double speed", [double, "--output", os.path.join(tmp, "double.wav")],
                 "unsupported_edit_list", os.path.join(tmp, "double.wav"))


def ffmpeg(*args):
    r = run(["ffmpeg", "-y", "-v", "error", *args])
    assert r.returncode == 0, (args, r.stderr)


def decoded(src, *args):
    """The report and the samples, or the error and nothing."""
    out = src + ".wav"
    r = run([DEC, src, "--overwrite", "--output", out, *args])
    if r.returncode:
        return json.loads(r.stderr)["error"], ()
    return json.loads(r.stdout), read_wav(out)[2]


def with_edits(src, dst, movie_timescale, *edits):
    """Copy an MP4 file whose moov box is its last one, with these parts:
    (segment_duration, media_time)."""
    with open(src, "rb") as f:
        d = bytearray(f.read())
    moov = d.rindex(b"moov") - 4
    trak, edts = d.index(b"trak", moov) - 4, d.index(b"edts", moov) - 4
    size = lambda at: struct.unpack(">I", d[at:at + 4])[0]
    assert moov + size(moov) == len(d)
    mvhd = d.index(b"mvhd", moov) + 4
    d[mvhd + 12:mvhd + 16] = struct.pack(">I", movie_timescale)
    entries = b"".join(struct.pack(">IiI", *edit, 0x10000) for edit in edits)
    box = struct.pack(">I4sI4sII", len(entries) + 24, b"edts", len(entries) + 16, b"elst", 0, len(edits)) + entries
    more = len(box) - size(edts)
    for at in (moov, trak):
        d[at:at + 4] = struct.pack(">I", size(at) + more)
    d[edts:edts + size(edts)] = box
    with open(dst, "wb") as f:
        f.write(d)
    return dst


def times(tmp):
    """Every sample lies where the file plays it."""
    path = lambda name: os.path.join(tmp, name)
    # Three seconds of a rising tone. No part of it sounds like another one.
    src = path("times.m4a")
    ffmpeg("-f", "lavfi", "-i", "aevalsrc=0.4*sin(2*PI*(200+150*t)*t):s=44100:d=3",
           "-c:a", "aac", "-aac_pns", "0", src)
    every = decoded(with_edits(src, path("whole.m4a"), 44100, (0, 0)))[1]
    n = len(every) // 1024
    zeros = (0,) * 44100

    def expect(name, file, samples, **fields):
        report, found = decoded(file)
        check(f"times: {name}, samples", found == samples,
              f"{len(found)} of {len(samples)} {report if 'code' in report else ''}")
        have = {k: report.get("decode", {}).get(k) for k in fields}
        check(f"times: {name}, report", have == fields, str(have))

    # Parts of the edit list, with a pause of a second.
    expect("late", with_edits(src, path("late.m4a"), 44100, (44100, -1), (50000, 1024)),
           every[1024:51024], start_time=1.0, silence_samples=0)
    expect("a pause between two parts",
           with_edits(src, path("pause.m4a"), 44100, (30000, 1024), (44100, -1), (40000, 60000)),
           every[1024:31024] + zeros + every[60000:100000], start_time=0.0, silence_samples=44100)
    expect("a part twice", with_edits(src, path("twice.m4a"), 44100, (30000, 5000), (30000, 5000)),
           every[5000:35000] * 2, silence_samples=0)
    error, _ = decoded(with_edits(src, path("never.m4a"), 44100, (44100, -1)))
    check("times: nothing is played", error.get("code") == "no_samples", str(error))

    # Times of the frames. The first one begins at -1024.
    def timed(name, times):
        ffmpeg("-i", src, "-c", "copy", "-bsf:a", f"setts={times}", path(name))
        return path(name)

    end = (n - 1) * 1024
    half = 60 * 1024
    file = timed("gap.m4a", "ts=TS+if(gte(N\\,60)\\,44100\\,0)")
    report, found = decoded(file)
    check("times: a gap in the media, samples",
          found[:end + 43076] == every[1024:half] + zeros + every[half:end], str(report)[:300])
    check("times: a gap in the media, report", report.get("decode", {}).get("silence_samples") == 44100)
    # A clock that is a thousandth slower or faster than the sound.
    for each in (1025, 1023):
        report, found = decoded(timed(f"clock{each}.m4a", f"ts=N*{each}-1024"))
        start = 1024 if each > 1024 else 1025
        check(f"times: a frame every {each} samples, all of them",
              len(found) >= end - 1024 and found == every[start:start + len(found)], f"{len(found)} {str(report)[:300]}")
        drift = report.get("decode", {}).get("drift", 0)
        check(f"times: a frame every {each} samples, drift", abs(drift * 44100 - n) < 3, str(drift))
    # Three times as slow. Nothing says which of the two is right.
    error, _ = decoded(timed("slow.m4a", "ts=N*3072-1024"))
    checks = error.get("details", {}).get("checks", [])
    check("times: too slow by far", error.get("code") == "mismatch"
          and "drift" in [c["name"] for c in checks] and not any(c["ok"] for c in checks), str(error))
    # The last frame lasts for a second.
    report, found = decoded(timed("last.m4a", "ts=TS:duration=if(gte(N\\,%d)\\,44100\\,1024)" % (n - 1)))
    check("times: a long last frame", found == every[1024:], f"{len(found)} {str(report)[:300]}")

    # The same frames in fragments.
    parts = path("fragments.mp4")
    ffmpeg("-i", src, "-c", "copy", "-movflags", "frag_keyframe+empty_moov+default_base_moof+delay_moov",
           "-frag_duration", "500000", parts)
    report, found = decoded(parts)
    plain = decoded(src)[1]
    check("times: fragments", len(found) >= len(plain) > 0 and found[:len(plain)] == plain
          and found == every[1024:1024 + len(found)], f"{len(found)} {str(report)[:300]}")


def with_checksums(frames):
    """Put a checksum into each frame of an MP3 file. The frames must hold
    their own data only, and end with bytes that are not used."""
    out = []
    for frame in frames:
        length = 17 if frame[3] >> 6 == 3 else 32
        crc = 0xFFFF
        for byte in frame[2:4 + length]:
            for bit in range(7, -1, -1):
                top = crc >> 15 ^ byte >> bit & 1
                crc = (crc << 1 & 0xFFFF) ^ (0x8005 if top else 0)
        assert frame[4] == 0 and frame[-2:] in (b"\0\0", b"UU", b"\xaa\xaa"), frame[-8:]
        out.append(frame[:1] + bytes([frame[1] & 0xFE]) + frame[2:4] + struct.pack(">H", crc) + frame[4:-2])
    return b"".join(out)


def mpeg_audio(tmp):
    """MP3 files that are not one plain stream from their first byte on."""
    path = lambda name: os.path.join(tmp, name)

    def make(name, *options, rate=44100, plain=True):
        plain = ["-write_xing", "0", "-id3v2_version", "0"] if plain else []
        ffmpeg("-f", "lavfi", "-i", f"aevalsrc=0.4*sin(2*PI*(200+150*t)*t):s={rate}:d=2",
               "-c:a", "libmp3lame", *options, *plain, path(name))
        with open(path(name), "rb") as f:
            return f.read()

    def write(name, *parts):
        with open(path(name), "wb") as f:
            f.write(b"".join(parts))
        return path(name)

    def split(data, bit_rate, rate):
        """The frames of a stream with a constant bit rate."""
        out, at = [], 0
        while at < len(data):
            length = 144 * bit_rate // rate + (data[at + 2] >> 1 & 1)
            out.append(data[at:at + length])
            at += length
        return out

    def error(name, file, code, frame):
        found, _ = decoded(file)
        details = found.get("details", {})
        check(f"mp3: {name}", found.get("code") == code and details.get("frame") == frame
              and abs(details.get("time", -1) - frame * 1152 / 44100) < 1e-6 and "position" in details, str(found)[:300])

    plain = make("plain.mp3", "-b:a", "128k")
    frames = split(plain, 128000, 44100)
    _, whole = decoded(path("plain.mp3"))
    n = len(frames)
    check("mp3: a stream without a tag", len(whole) == 1152 * n)

    # Two files in a row, each with a tag. Both are played.
    tagged = make("tagged.mp3", "-b:a", "128k", plain=False)
    assert tagged[:3] == b"ID3"
    report, found = decoded(write("both.mp3", tagged, tagged))
    once = decoded(path("tagged.mp3"))[1]
    # The tag of the second one is played as a frame of silence. Behind it lie
    # all frames of the plain stream. Only the first one hears what was before.
    second = len(once) + 1152
    check("mp3: two files in a row", len(once) == 2 * 44100 and found[:len(once)] == once
          and len(found) == second + len(whole) and found[second + 1152:] == whole[1152:], f"{len(found)} {len(once)}")

    # The beginning is missing. A frame can use data of the ones before it.
    for cut in (1, 2, 5, 9):
        report, found = decoded(write("front.mp3", *frames[cut:]))
        silent = report.get("decode", {}).get("silent_frames", n)
        behind = 1152 * (silent + 1)
        check(f"mp3: without the first {cut} frames", 0 <= silent < 5 and not any(found[:1152 * silent])
              and found[behind:] == whole[1152 * cut + behind:], f"silent {silent}")

    error("cut in the last frame", write("end.mp3", plain[:-100]), "truncated", n - 1)
    error("other bytes in the middle", write("middle.mp3", *frames[:40], b"no sound" * 40, *frames[40:]),
          "invalid_bitstream", 40)
    other = make("other.mp3", "-b:a", "128k", rate=48000)
    error("another stream behind it", write("other.mp3", plain, other), "unsupported_format", n)

    # Checksums, in frames of which each holds its own data only.
    alone = split(make("alone.mp3", "-b:a", "256k", "-reservoir", "0"), 256000, 44100)
    expected = decoded(path("alone.mp3"))[1]
    report, found = decoded(write("checksums.mp3", with_checksums(alone)))
    check("mp3: with checksums", len(expected) > 0 and found == expected, str(report)[:300])


def notations(tmp):
    """The report in all three notations, and the fields that every file has."""
    src = os.path.join(SAMPLES, "sample.mp4")
    out = os.path.join(tmp, "notation.wav")
    r = {n: run([DEC, src, "--overwrite", "--format", n, "--output", out]) for n in ("json", "xml", "csv")}
    report = json.loads(r["json"].stdout)
    fields = ["audio_tracks", "selected_audio_track", "selected_stream_index", "codec_name", "profile", "frames",
              "samples_per_channel", "priming_samples", "trailing_samples", "sample_rate", "channels", "peak_abs",
              "rms", "start_time", "silence_samples", "drift", "silent_frames", "trim_source"]
    check("report: fields of decode", list(report["decode"]) == fields, str(list(report["decode"])))
    checks = ["stream_count", "stream0.codec_type", "stream0.codec_name", "stream0.sample_rate", "stream0.channels",
              "stream0.duration", "format.duration", "drift", "frames_decoded", "pcm_samples", "output_size",
              "mismatched_samples", "data_digest"]
    check("report: checks", [c["name"] for c in report["checks"]] == checks and all(c["ok"] for c in report["checks"]))
    check("report: size of the output", report["output"]["size"] == os.path.getsize(out))
    root = ET.fromstring(r["xml"].stdout)
    check("report: xml", root.tag == "decode" and root.get("verified") == "true"
          and list(root.find("selection").keys()) == fields and len(root.find("checks")) == len(checks))
    rows = [line.split(",") for line in r["csv"].stdout.splitlines()]
    decode = next(row for row in rows if row[0] == "decode")
    check("report: csv", [row[0] for row in rows] == ["omva", "input", "output", "decode", "stream"] + ["check"] * len(checks) + ["verified"]
          # Only CSV has a place for the dialogue level, which AAC does not state.
          and len(decode) == len(fields) + 2 and decode[-1] == "" and decode[5] == "LC", str(rows)[:300])


def sample_entries(tmp):
    """AAC in MP4 and in MOV. ffmpeg writes entries of version 1 into MOV, and
    of version 2 for rates above 65535 Hz."""
    for rate, version in ((48000, 1), (88200, 2), (96000, 2)):
        src, ref = gen_fixture(
            tmp, f"entry{rate}",
            f"sine=frequency=1000:sample_rate={rate}:duration=1,volume=0.5", ["-aac_pns", "0"], 2)
        compare(f"sine-{rate}-mp4", src, ref)
        mov = os.path.join(tmp, f"entry{rate}.mov")
        r = run(["ffmpeg", "-y", "-v", "error", "-i", src, "-c", "copy", mov])
        assert r.returncode == 0, r.stderr
        with open(mov, "rb") as f:
            d = f.read()
        entry = d.index(b"mp4a", d.index(b"stsd")) - 4
        check(f"mov {rate}: entry of version {version}", d[entry + 16:entry + 18] == bytes([0, version]))
        r = run([DEC, mov, "--output", mov + ".wav"])
        check(f"mov {rate}: exit 0", r.returncode == 0, r.stderr.strip()[:200])
        if r.returncode == 0:
            with open(mov + ".wav", "rb") as f, open(src + ".ours.wav", "rb") as g:
                check(f"mov {rate}: the same bytes as from mp4", f.read() == g.read())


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

    # Joint stereo. The channels differ, so that the encoder codes mid and
    # side, mid alone, and intensity in phase and out of phase.
    tones = ("aevalsrc=0.3*sin(2*PI*220*t)*(1+sin(2*PI*3*t))/2+0.1*sin(2*PI*2500*t)"
             "|0.3*sin(2*PI*330*t)+0.05*sin(2*PI*5200*t):s=44100:d=1.5[tones];"
             "anoisesrc=c=white:a=0.08:sample_rate=44100:d=1.5:seed=11,highpass=f=2000,"
             "pan=stereo|c0=c0|c1=%s*c0[noise];[tones][noise]amix=inputs=2:normalize=0")
    for name, tool, gain in [("ms-stereo", "-aac_ms", "0.6"),
                             ("intensity-in-phase", "-aac_is", "0.6"),
                             ("intensity-out-of-phase", "-aac_is", "-0.6")]:
        src, ref = gen_joint_stereo(tmp, name, tones % gain, tool, ["-b:a", "64k"])
        compare(name, src, ref)
    clicks = "aevalsrc=0.8*eq(mod(n\\,6000)\\,0):s=44100:d=1.5,pan=stereo|c0=c0|c1=0.4*c0"
    src, ref = gen_joint_stereo(tmp, "stereo-clicks", clicks, "-aac_is", ["-b:a", "96k"])
    compare("stereo-clicks", src, ref)

    # PNS-bearing fixtures: energy comparison.
    for name, noise in [("pns-white", "anoisesrc=c=white:a=0.2:sample_rate=44100:d=1.5:seed=11"),
                        ("pns-pink", "anoisesrc=c=pink:a=0.3:sample_rate=44100:d=1.5:seed=11")]:
        src, ref = gen_fixture(tmp, name, noise, ["-b:a", "24k"], 1)
        compare_energy(name, src, ref)

    # The presented part of a track.
    src, _ = gen_fixture(tmp, "edits", sine, ["-aac_pns", "0"], 1)
    presented_part(tmp, src)

    # Late sound, pauses, clocks that differ, fragments.
    times(tmp)

    # The sample entries of ISO and of QuickTime.
    sample_entries(tmp)
    notations(tmp)

    # Existing project fixtures. The outputs lie beside them, so use copies.
    sample_mp4 = shutil.copy(os.path.join(SAMPLES, "sample.mp4"), tmp)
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
    sample_mp3 = shutil.copy(os.path.join(SAMPLES, "sample.mp3"), tmp)
    ref = os.path.join(tmp, "samplemp3_ref.wav")
    run(["ffmpeg", "-y", "-v", "error", "-i", sample_mp3,
         "-c:a", "pcm_s16le", ref])
    compare("project-sample.mp3", sample_mp3, ref)

    # MP3 files that are more, or less, than one stream.
    mpeg_audio(tmp)

    # Error cases. First create the video-only fixture used below.
    run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi",
         "-i", "testsrc=duration=1:size=320x240:rate=10",
         "-c:v", "libx264", "-pix_fmt", "yuv420p",
         os.path.join(tmp, "vidonly.mp4")])
    out = os.path.join(tmp, "err.wav")
    # The standards have no Layer II below 16 kHz. Frames of 160 kbit/s and 8 kHz.
    layer2 = os.path.join(tmp, "layer2.mp2")
    with open(layer2, "wb") as f:
        f.write((b"\xff\xe5\xe8\x00" + bytes(2876)) * 4)
    expect_error("layer2-input",
                 [layer2, "--output", out],
                 "unsupported_profile", out)
    # A truncated MP3 is a corrupt file.
    trunc = os.path.join(tmp, "trunc.mp3")
    with open(os.path.join(tmp, "mp3_sine.mp3"), "rb") as f:
        head = f.read(3000)
    with open(trunc, "wb") as f:
        f.write(head)
    expect_error("truncated-mp3",
                 [trunc, "--output", out],
                 "truncated", out)
    expect_error("missing-input",
                 [os.path.join(tmp, "missing.mp4"), "--output", out],
                 "file_not_found", out)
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
