#!/usr/bin/env python3
"""probe conformance tests for spec 0.3, on files that another program writes.

The unit tests in src/ check the rules on files that are built byte by byte.
Here ffmpeg writes the files, and what probe has to report follows from what
ffmpeg was given: the size and the shape of the pixels, the turn of the
picture, the number of samples. What another reader says about the files is
not used (spec 10). No binary fixtures are stored in the repo.

- golden: JSON, XML and CSV of the sample files, and twice the same output.
- names: codec_name for 38 combinations of codec and container (5.6).
- picture: pixels, shape and turn (5.7). A mark in a corner shows where a
  player puts the picture.
- times: a track that starts late, and the same recording in fragments (5.5).
- channels, rates: values that the entry states wrongly (11.2, 11.9).
- qtv2, esds: entries of version 2, and the search in esds (11.4, 11.10).
- subs: tracks that are neither video nor audio (11.1).
- mpeg: length and rest of MPEG audio that is joined, cut or damaged (11.12).
- wav: sizes that are unknown or have 64 bits, and coded sound (11.13).
- frames: files that are nothing but frames of sound (11.15).
- formats: other containers, and files that probe does not read (11.15).

Run: python3 tests/probe/run_tests.py   (expects target/release built)
"""
import json
import math
import os
import random
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
PROBE = os.path.join(ROOT, "target", "release", "probe")
SAMPLES = os.path.join(ROOT, "tests", "samples")
SOUND = "sine=frequency=440:sample_rate=48000:duration=0.5"

FAILURES = []


def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + (f"  [{detail}]" if detail and not cond else ""))
    if not cond:
        FAILURES.append(name)


def expect(name, found, expected):
    """All expected fields have the expected value; None means omitted."""
    wrong = {k: found.get(k) for k, v in expected.items() if found.get(k) != v}
    check(name, not wrong, f"expected {expected}, found {wrong}")


def ffmpeg(*args):
    r = subprocess.run(["ffmpeg", "-y", "-v", "error", *args], capture_output=True, timeout=120)
    if r.returncode != 0:
        raise RuntimeError(f"ffmpeg {' '.join(args)}: {r.stderr.decode(errors='replace')[:300]}")
    return r.stdout


def run_probe(path, notation="json"):
    r = subprocess.run([PROBE, "--format", notation, path], capture_output=True, text=True, timeout=60)
    return r.returncode, r.stdout, r.stderr


def probe_json(path):
    code, out, err = run_probe(path)
    assert code == 0, (path, err)
    return json.loads(out)


def together(work, items):
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        return list(pool.map(work, items))


def read(path):
    with open(path, "rb") as f:
        return f.read()


def write(path, *parts):
    with open(path, "wb") as f:
        f.write(b"".join(parts))
    return path


# ---------- output ----------

def test_golden(tmp):
    for sample in ("sample.mp4", "sample.mp3", "sample.wav"):
        path = os.path.join(SAMPLES, sample)
        for notation in ("json", "xml", "csv"):
            expected = read(os.path.join(SAMPLES, f"probe-{sample}.{notation}")).decode()
            code, out, _ = run_probe(path, notation)
            check(f"golden: {sample} as {notation}", (code, out) == (0, expected), out[:200])
        check(f"golden: {sample} twice", run_probe(path) == run_probe(path))


# ---------- sample entries ----------

NAMES = [
    ("mp4", "libx264", "h264"), ("mp4", "mpeg4", "mpeg4"), ("mp4", "mpeg2video", "mpeg2video"),
    ("mp4", "mpeg1video", "mpeg1video"), ("mp4", "mjpeg", "mjpeg"), ("mp4", "png", "png"),
    ("mp4", "libvpx-vp9", "vp9"), ("mov", "mpeg4", "mpeg4"), ("mov", "mpeg2video", "mpeg2video"),
    ("mov", "mpeg1video", "mpeg1video"), ("mov", "mjpeg", "mjpeg"), ("mov", "png", "png"),
    ("mov", "prores_ks", "prores"), ("mov", "dnxhd", "dnxhd"), ("3gp", "h263", "h263"),
    ("mp4", "aac", "aac"), ("mp4", "ac3", "ac3"), ("mp4", "eac3", "eac3"), ("mp4", "dca", "dts"),
    ("mp4", "libopus", "opus"), ("mp4", "libmp3lame", "mp3"), ("mp4", "mp2", "mp2"),
    ("mp4", "pcm_s24be", "pcm_s24be"), ("mp4", "pcm_f32le", "pcm_f32le"), ("mov", "aac", "aac"),
    ("mov", "ac3", "ac3"), ("mov", "libmp3lame", "mp3"), ("mov", "pcm_u8", "pcm_u8"),
    ("mov", "pcm_s16le", "pcm_s16le"), ("mov", "pcm_s16be", "pcm_s16be"), ("mov", "pcm_s24le", "pcm_s24le"),
    ("mov", "pcm_s32be", "pcm_s32be"), ("mov", "pcm_f32le", "pcm_f32le"), ("mov", "pcm_f64be", "pcm_f64be"),
    ("mov", "pcm_alaw", "alaw"), ("mov", "pcm_mulaw", "mulaw"), ("mov", "adpcm_ms", "adpcm_ms"),
    ("mov", "adpcm_ima_wav", "adpcm_ima_wav"),
]


def test_names(tmp):
    more = {"dnxhd": ["-b:v", "36M", "-pix_fmt", "yuv422p", "-s", "1920x1080"], "h263": ["-s", "176x144"]}

    def one(case):
        container, encoder, _ = case
        path = os.path.join(tmp, f"name-{encoder}.{container}")
        ffmpeg("-f", "lavfi", "-i", "testsrc=size=160x90:rate=25:duration=0.2", "-f", "lavfi", "-i", SOUND,
               "-map", "0" if NAMES.index(case) < 15 else "1", "-ac", "2", "-c", encoder,
               *more.get(encoder, []), "-strict", "-2", path)
        return probe_json(path)["streams"][0]

    for (container, encoder, name), stream in zip(NAMES, together(one, NAMES)):
        expected = {"codec_name": name}
        if stream["codec_type"] == "audio":
            # The encoder of layer II starts 481 samples early, and leaves out
            # what does not fill its last frame.
            length = 21 * 1152 - 481 if encoder == "mp2" else 24000
            expected.update(sample_rate=48000, channels=2, duration=round(length / 48000, 6))
        expect(f"names: {encoder} in {container}", stream, expected)


def test_channels(tmp):
    def one(case):
        encoder, container = case
        path = os.path.join(tmp, f"channels-{encoder}.{container}")
        ffmpeg("-f", "lavfi", "-i", SOUND, "-ac", "6", "-c:a", encoder, path)
        reported = [probe_json(path)["streams"][0].get("channels")]
        # A decoder follows its configuration, whatever the field of the
        # entry says.
        data = bytearray(read(path))
        entry = data.find(b"stsd") + 12
        assert data[entry + 24:entry + 26] == b"\0\6"
        for stated in (2, 0, 100):
            data[entry + 24:entry + 26] = struct.pack(">H", stated)
            reported.append(probe_json(write(path + ".mp4", data))["streams"][0].get("channels"))
        return reported

    cases = [("aac", "m4a"), ("ac3", "mp4"), ("eac3", "mp4"), ("libopus", "mp4"), ("flac", "mp4"), ("alac", "m4a")]
    for (encoder, _), reported in zip(cases, together(one, cases)):
        check(f"channels: 5.1 as {encoder}, whatever the field states", reported == [6] * 4, str(reported))


def test_sample_rates(tmp):
    cases = [(codec, ext, rate) for codec, ext, rates in [
        ("aac", "mp4", (48000, 88200, 96000)), ("aac", "mov", (48000, 88200, 96000)),
        ("flac", "mp4", (48000, 88200, 192000)),
        ("alac", "m4a", (48000, 96000, 176400)), ("alac", "mov", (48000, 96000)),
        ("pcm_s16le", "mp4", (48000, 96000)), ("pcm_s24le", "mov", (48000, 96000, 192000)),
        ("truehd", "mp4", (48000, 96000))] for rate in rates]

    def one(case):
        codec, ext, rate = case
        path = os.path.join(tmp, f"{codec}-{rate}.{ext}")
        ffmpeg("-f", "lavfi", "-i", f"sine=frequency=440:sample_rate={rate}:duration=0.5",
               "-ac", "2", "-c:a", codec, "-strict", "-2", path)
        return probe_json(path)["streams"][0]

    for (codec, ext, rate), stream in zip(cases, together(one, cases)):
        expect(f"rates: {codec} in {ext} at {rate}", stream, {"sample_rate": rate, "channels": 2})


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
    write(path, ftyp, mdat, moov)


def test_qt_v2(tmp):
    for channels, rate in ((6, 48000), (2, 44100)):
        path = os.path.join(tmp, f"qt2_{channels}_{rate}.mp4")
        make_v2_mp4(path, channels, rate)
        expect(f"qtv2: {channels} channels at {rate}", probe_json(path)["streams"][0],
               {"codec_type": "audio", "channels": channels, "sample_rate": rate})


def test_object_type(tmp):
    # ffmpeg writes the number of the track into the ES_ID. 4 is also the
    # tag of the descriptor that holds the objectTypeIndication.
    path = os.path.join(tmp, "five_tracks.mp4")
    inputs = [a for f in range(5) for a in
              ("-f", "lavfi", "-i", f"sine=frequency={440 + 110 * f}:sample_rate=48000:duration=0.5")]
    maps = [a for f in range(5) for a in ("-map", str(f))]
    ffmpeg(*inputs, *maps, "-c:a", "aac", "-c:a:3", "libmp3lame", path)
    names = [s["codec_name"] for s in probe_json(path)["streams"]]
    check("esds: the fourth of five tracks is mp3", names == ["aac", "aac", "aac", "mp3", "aac"], str(names))


def test_subtitle_track(tmp):
    srt = write(os.path.join(tmp, "subs.srt"), b"1\n00:00:00,000 --> 00:00:01,000\nHello\n\n"
                                               b"2\n00:00:01,000 --> 00:00:02,000\nWorld\n")
    path = os.path.join(tmp, "with_subs.mp4")
    ffmpeg("-f", "lavfi", "-i", "testsrc=duration=2:size=320x240:rate=10", "-f", "lavfi", "-i",
           "sine=frequency=440:duration=2", "-i", srt, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
           "-c:s", "mov_text", "-shortest", path)
    data = read(path)
    assert data.count(b"sbtl") == 1
    # ffmpeg writes the handler `sbtl`. The others are put in by hand.
    for handler, codec_type in ((b"sbtl", "subtitle"), (b"text", "subtitle"), (b"subt", "subtitle"), (b"meta", "data")):
        write(path, data.replace(b"sbtl", handler))
        streams = probe_json(path)["streams"]
        name = f"subs: handler {handler.decode()}"
        check(f"{name}: all three tracks", [s["codec_type"] for s in streams] == ["video", "audio", codec_type],
              str(streams))
        expect(f"{name}: fields of the third", streams[-1],
               {"index": 2, "codec_name": "tx3g", "width": None, "sample_rate": None, "channels": None})
    code, out, _ = run_probe(path, "csv")
    rows = [line for line in out.splitlines() if line.startswith("stream,2,tx3g,data,")]
    check("subs: csv has the row", (code, len(rows)) == (0, 1), out)


# ---------- the picture as it is shown ----------

def corner(path, size):
    """The corner in which a player shows the white mark: (right, bottom)."""
    width, height = size
    picture = ffmpeg("-i", path, "-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", "-")
    assert len(picture) == width * height, (len(picture), size)
    bright = [i for i, value in enumerate(picture) if value > 128]
    x, y = (sum(f(i) for i in bright) / len(bright) for f in (lambda i: i % width, lambda i: i // width))
    return x > width / 2, y > height / 2


def test_picture(tmp):
    # A white mark in the upper left corner of the stored picture.
    base = os.path.join(tmp, "mark.mp4")
    ffmpeg("-f", "lavfi", "-i", "color=black:size=160x96:rate=25:duration=0.2,drawbox=0:0:32:32:white:fill",
           "-c:v", "libx264", "-pix_fmt", "yuv420p", base)
    # ffmpeg counts the angle against the clock, and mirrors after turning.
    for degrees in (0, 90, 180, 270):
        for flip in ([], ["-display_hflip:v:0"], ["-display_vflip:v:0"]):
            path = os.path.join(tmp, f"turned-{degrees}{''.join(flip).strip('-').replace(':', '')}.mp4")
            ffmpeg("-display_rotation:v:0", str(-degrees), *flip, "-i", base, "-c", "copy", path)
            s = probe_json(path)["streams"][0]
            shown = (96, 160) if degrees in (90, 270) else (160, 96)
            name = f"picture: {degrees} degrees{' and ' + flip[0][9:14] if flip else ''}"
            expect(name, s, {"width": 160, "height": 96, "display_width": shown[0], "display_height": shown[1],
                             "mirrored": bool(flip)})
            # Where the mark goes if the picture is mirrored and then turned.
            x, y = (1 if s["mirrored"] else -1), -1
            for _ in range(round(s["rotation"] / 90)):
                x, y = -y, x
            check(f"{name}: a player shows the corner there", corner(path, shown) == (x > 0, y > 0),
                  f"{corner(path, shown)}, {s}")

    # 144 x 108 pixels of 4:3 are 192 x 108, and the other way round if turned.
    wide, turned = (os.path.join(tmp, f"{n}.mp4") for n in ("wide", "wide-turned"))
    ffmpeg("-f", "lavfi", "-i", "testsrc=size=144x108:rate=25:duration=0.2", "-vf", "setsar=4/3",
           "-c:v", "libx264", "-pix_fmt", "yuv420p", wide)
    ffmpeg("-display_rotation:v:0", "-90", "-i", wide, "-c", "copy", turned)
    for path, rotation, display in ((wide, 0, (192, 108)), (turned, 90, (108, 192))):
        expect(f"picture: pixels of 4:3, turned by {rotation}", probe_json(path)["streams"][0],
               {"width": 144, "height": 108, "rotation": rotation, "display_width": display[0],
                "display_height": display[1]})


# ---------- times ----------

def test_times(tmp):
    # 48 pictures at 24 fps, stored out of order, and a second of sound that
    # begins half a second later. AAC begins 1024 samples before it.
    for codec, early in (("pcm_s16le", 0), ("aac", 1024 / 48000)):
        late, parts = (os.path.join(tmp, f"{n}-{codec}.mov") for n in ("late", "parts"))
        ffmpeg("-f", "lavfi", "-i", "testsrc=size=160x90:rate=24:duration=2", "-itsoffset", "0.5", "-f", "lavfi", "-i",
               "sine=frequency=440:sample_rate=48000:duration=1", "-map", "0", "-map", "1", "-c:v", "libx264",
               "-g", "12", "-bf", "2", "-pix_fmt", "yuv420p", "-c:a", codec, late)
        ffmpeg("-i", late, "-c", "copy", "-movflags", "frag_keyframe+empty_moov+default_base_moof+delay_moov", parts)
        for name, path in (("tables", late), ("fragments", parts)):
            report = probe_json(path)
            video, sound = report["streams"]
            name = f"times: {name} with {codec}"
            expect(f"{name}, video", video, {"start_time": 0.0, "duration": 2.0, "avg_frame_rate": 24, "sample_entries": 1})
            expect(f"{name}, sound begins later", sound, {"start_time": round(0.5 - early, 6), "sample_entries": 1})
            # In fragments, nothing states that the last packet is cut.
            most = 1 + early + (1024 / 48000 if codec == "aac" and path == parts else 0)
            check(f"{name}, length of the sound", 1 + early - 1e-6 <= sound["duration"] <= most + 1e-6, str(sound))
            expect(f"{name}, file", report["format"], {"duration": 2.0, "start_time": 0.0, "unrecognized_bytes": 0})


# ---------- MPEG audio and WAV ----------

def test_mpeg_audio(tmp):
    rate, length = 44100, 2 * 44100
    source = ["-f", "lavfi", "-i", f"aevalsrc=0.3*sin(2*PI*330*t)*(1+sin(5*t)):sample_rate={rate}:duration=2", "-ac", "2"]
    variable = ["-c:a", "libmp3lame", "-q:a", "4"]
    raw = ["-write_xing", "0", "-id3v2_version", "0"]

    def make(case):
        name, options = case
        path = os.path.join(tmp, name)
        ffmpeg(*source, *options, path)
        return read(path)

    whole, bare, constant, other, layer2 = together(make, [
        ("whole.mp3", variable), ("bare.mp3", variable + raw),
        ("constant.mp3", ["-c:a", "libmp3lame", "-b:a", "128k", *raw]),
        ("other.mp3", ["-ar", "48000", "-c:a", "libmp3lame", "-b:a", "128k", *raw]),
        ("layer2.mp2", ["-c:a", "mp2", "-b:a", "192k"])])
    # The encoder starts 1105 samples early and fills its last frame.
    frames = math.ceil((length + 1105) / 1152)
    noise = random.Random(3).randbytes(3000)
    tag = b"ID3\x04\0\0\0\0\x07\x68".ljust(1010, b"\0")
    for name, parts, codec, samples, rest, missing in [
            ("variable bit rate", [whole], "mp3", length, 0, 0),
            ("variable bit rate without a tag frame", [bare], "mp3", frames * 1152, 0, None),
            ("layer II", [layer2], "mp2", math.ceil(length / 1152) * 1152, 0, None),
            ("two files in a row", [bare, bare], "mp3", 2 * frames * 1152, 0, None),
            ("two files in a row, each with a tag", [tag, bare, tag, bare], "mp3", 2 * frames * 1152, 0, None),
            ("another sample rate behind it", [constant, other], "mp3", frames * 1152, len(other), None),
            ("noise in front of it", [noise, bare], "mp3", frames * 1152, 3000, None),
            ("noise in the middle", [bare, noise, bare], "mp3", 2 * frames * 1152, 3000, None),
            ("zero bytes behind it", [bare, bytes(5000)], "mp3", frames * 1152, 0, None)]:
        report = probe_json(write(os.path.join(tmp, "case.mp3"), *parts))
        duration = round(samples / rate, 6)
        expect(f"mpeg: {name}", {**report["streams"][0], **report["format"]},
               {"codec_name": codec, "duration": duration, "sample_rate": rate, "channels": 2,
                "unrecognized_bytes": rest, "missing_frames": missing})
    # Half of the file is gone. The tag frame states how much there was.
    report = probe_json(write(os.path.join(tmp, "case.mp3"), whole[:len(whole) // 2]))["format"]
    check("mpeg: cut in half", 0.8 < report["duration"] < 1.2 and 30 < report["missing_frames"] < 50, str(report))


def test_wav(tmp):
    def one(case):
        name, options, _ = case
        data = ffmpeg("-f", "lavfi", "-i", SOUND, "-ac", "2", *options, "-f", "wav", "-")
        return probe_json(write(os.path.join(tmp, f"{name.replace(' ', '-')}.wav"), data))

    # To a pipe, ffmpeg cannot write the sizes at the end.
    cases = [
        ("16 bits to a pipe", ["-c:a", "pcm_s16le"], ("pcm_s16le", 24000 / 48000)),
        ("24 bits to a pipe", ["-c:a", "pcm_s24le"], ("pcm_s24le", 0.5)),
        ("float to a pipe", ["-c:a", "pcm_f32le"], ("pcm_f32le", 0.5)),
    ]
    for (name, _, (codec, duration)), report in zip(cases, together(one, cases)):
        expect(f"wav: {name}", {**report["streams"][0], **report["format"]},
               {"codec_name": codec, "duration": duration, "unrecognized_bytes": 0})
    for name, options, codec in [("64-bit sizes", ["-c:a", "pcm_s16le", "-rf64", "always"], "pcm_s16le"),
                                 ("ADPCM", ["-c:a", "adpcm_ms"], "adpcm_ms"), ("MP3", ["-c:a", "libmp3lame"], "mp3")]:
        path = os.path.join(tmp, "coded.wav")
        ffmpeg("-f", "lavfi", "-i", SOUND, "-ac", "2", *options, path)
        stream = probe_json(path)["streams"][0]
        # The last block of a coder can be longer than the signal.
        check(f"wav: {name}", stream["codec_name"] == codec and 0.5 <= stream["duration"] < 0.55, str(stream))


def test_frames_of_sound(tmp):
    # 0.4 s at 48 kHz. The encoders begin 1024 and 256 samples early and fill the last frame.
    for name, form, early, frame in (("aac", "adts", 1024, 1024), ("ac3", "ac3", 256, 1536), ("eac3", "eac3", 256, 1536)):
        path = os.path.join(tmp, "a." + name)
        ffmpeg("-f", "lavfi", "-i", "sine=sample_rate=48000:duration=0.4", path)
        code, out, err = run_probe(path)
        report = json.loads(out) if code == 0 else {"streams": [{}], "format": {}, "checks": [{}]}
        frames = math.ceil((19200 + early) / frame)
        stream, whole = report["streams"][0], report["format"]
        check(f"frames: {name}", (stream.get("codec_name"), stream.get("sample_rate"), stream.get("channels")) == (name, 48000, 1)
              and (whole["format_name"], whole["unrecognized_bytes"]) == (form, 0)
              and abs(stream["duration"] - frames * frame / 48000) < 1e-6 and report["checks"][0]["actual"] == str(frames), out + err)


def test_pictures(tmp):
    """A file with a single picture has neither a duration nor a rate."""
    for name, form, codec in (("a.png", "png", "png"), ("a.jpg", "jpeg", "mjpeg")):
        path = os.path.join(tmp, name)
        ffmpeg("-f", "lavfi", "-i", "testsrc=size=160x90", "-frames:v", "1", path)
        size = os.path.getsize(path)
        with open(path, "ab") as f:
            f.write(b"more")
        code, out, err = run_probe(path)
        report = json.loads(out) if code == 0 else {"streams": [{}], "format": {}}
        stream, whole = report["streams"][0], report["format"]
        check(f"pictures: {name}", (stream.get("codec_name"), stream.get("width"), stream.get("height")) == (codec, 160, 90)
              and (whole.get("format_name"), whole.get("size"), whole.get("unrecognized_bytes")) == (form, size + 4, 4), out + err)
        check(f"pictures: {name} states no time", not {"duration", "bit_rate", "avg_frame_rate"} & (set(stream) | set(whole)), out)


def test_other_formats(tmp):
    video = ["-f", "lavfi", "-i", "testsrc=size=160x90:rate=25:duration=0.4"]
    sound = ["-f", "lavfi", "-i", SOUND]
    mp3 = ["-c:v", "mpeg4", "-c:a", "libmp3lame"]
    cases = [
        ("a.avi", video + sound + mp3, "avi", ["mp3", "mpeg4"]),
        ("a.mpg", video + sound + ["-c:v", "mpeg2video", "-c:a", "mp2"], "mpeg", ["mp2", "mpeg2video"]),
        ("a.flv", video + ["-c:v", "libx264"], "flv", ["h264"]), ("a.mxf", video + ["-c:v", "mpeg2video"], "mxf", ["mpeg2video"]),
        ("a.opus", sound, "ogg", ["opus"]), ("a.aiff", sound, "aiff", ["pcm_s16be"]), ("a.caf", sound, "caf", ["pcm_s16be"]),
        ("a.au", sound, "au", ["pcm_s16be"]), ("a.wmv", video + ["-c:v", "msmpeg4"], "asf", None), ("a.w64", sound, "wave64", None),
    ]

    def one(case):
        path = os.path.join(tmp, case[0])
        ffmpeg(*case[1], path)
        return run_probe(path)

    for (name, _, expected, codecs), (code, out, err) in zip(cases, together(one, cases)):
        if codecs:
            report = json.loads(out) if code == 0 else {"streams": [], "format": {}}
            found = report["format"].get("format_name"), sorted(stream["codec_name"] for stream in report["streams"])
            check(f"formats: {name} is {expected}", found == (expected, codecs), str(found) + err)
            continue
        error = json.loads(err)["error"] if err else {}
        found = (code, out, error.get("code"), error.get("details"))
        check(f"formats: {name} is {expected}", found == (1, "", "unsupported_format", {"format": expected}), str(found))


def main():
    groups = [test_golden, test_names, test_picture, test_times, test_channels, test_sample_rates, test_qt_v2,
              test_object_type, test_subtitle_track, test_mpeg_audio, test_wav, test_frames_of_sound,
              test_pictures, test_other_formats]
    for group in groups:
        with tempfile.TemporaryDirectory() as tmp:
            try:
                group(tmp)
            except Exception as e:
                check(f"{group.__name__} runs to its end", False, repr(e)[:600])

    print()
    if FAILURES:
        print(f"{len(FAILURES)} FAILURES: {FAILURES}")
        return 1
    print("ALL TESTS PASSED")
    return 0


if __name__ == "__main__":
    sys.exit(main())
