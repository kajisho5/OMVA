#!/usr/bin/env python3
"""Acceptance tests for reading Matroska and WebM (docs/matroska-spec.md).

ffmpeg writes files with many combinations of codecs. OMVA turns them into MP4,
and ffmpeg reads both: every packet, picture and sample of sound has to be the
same. The unit tests in src/matroska_tests.rs check the rules on files that are
put together byte by byte.

Run: python3 tests/matroska/run_tests.py   (expects target/release built)
"""
import array
import json
import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
FAILURES = []
PICTURES = ["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30000/1001:duration=1.5"]
SOUND = ["-f", "lavfi", "-i", "sine=440:sample_rate=48000:duration=1.5"]
X264 = ["-c:v", "libx264", "-bf", "3"]
LIBVPX = ["-deadline", "realtime", "-cpu-used", "8"]
# Name: the arguments of ffmpeg behind the pictures and the sound, and the codecs
# that probe states.
FILES = {
    "aac.mkv": ([*X264, "-c:a", "aac"], ["h264", "aac"]),
    "flac.mkv": (["-c:v", "libx265", "-x265-params", "log-level=error", "-c:a", "flac"], ["hevc", "flac"]),
    "av1.mkv": (["-c:v", "libaom-av1", "-cpu-used", "8", "-c:a", "libopus"], ["av1", "opus"]),
    "vp9.webm": (["-c:v", "libvpx-vp9", *LIBVPX, "-c:a", "libopus"], ["vp9", "opus"]),
    "vp9-10.webm": (["-c:v", "libvpx-vp9", *LIBVPX, "-pix_fmt", "yuv420p10le", "-c:a", "libopus", "-frame_duration", "60"], ["vp9", "opus"]),
    "vp8.webm": (["-c:v", "libvpx", *LIBVPX, "-c:a", "libvorbis"], ["vp8", "vorbis"]),
    "mpeg4.mkv": (["-c:v", "mpeg4", "-c:a", "libmp3lame"], ["mpeg4", "mp3"]),
    "mpeg2.mkv": (["-c:v", "mpeg2video", "-bf", "2", "-c:a", "ac3"], ["mpeg2video", "ac3"]),
    "mpeg1.mkv": (["-c:v", "mpeg1video", "-c:a", "mp2"], ["mpeg1video", "mp2"]),
    "prores.mkv": (["-c:v", "prores_ks", "-c:a", "pcm_s24le"], ["prores", "pcm_s24le"]),
    "mjpeg.mkv": (["-c:v", "mjpeg", "-c:a", "alac"], ["mjpeg", "alac"]),
    "eac3.mkv": ([*X264, "-c:a", "eac3"], ["h264", "eac3"]),
    "pcm.mkv": ([*X264, "-c:a", "pcm_s16le"], ["h264", "pcm_s16le"]),
    "float.mkv": ([*X264, "-c:a", "pcm_f32le"], ["h264", "pcm_f32le"]),
    "low.mkv": ([*X264, "-ar", "22050", "-c:a", "libmp3lame"], ["h264", "mp3"]),
    "live.mkv": ([*X264, "-c:a", "aac", "-live", "1"], ["h264", "aac"]),
    "late.mkv": ([*X264, "-bsf:v", "setts=ts=TS+700/1001*30", "-c:a", "aac"], ["h264", "aac"]),
}
TEXT = "1\n00:00:00,300 --> 00:00:00,800\nFirst line\n\n2\n00:00:00,800 --> 00:00:01,200\n<i>Second</i> line\n"
CHAPTERS = ";FFMETADATA1\ntitle=Example\n" + "".join(
    f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle={name}\n" for start, end, name in ((0, 700, "One"), (700, 1500, "Two")))


def check(name, cond, detail=""):
    print(("PASS " if cond else "FAIL ") + name + (f"  [{detail}]" if detail and not cond else ""), flush=True)
    if not cond:
        FAILURES.append(name)


def media(program, *args):
    r = subprocess.run([program, "-v", "error", *args], capture_output=True, stdin=subprocess.DEVNULL, timeout=120)
    if r.returncode != 0:
        raise RuntimeError(f"{program} {' '.join(args)}: {r.stderr.decode(errors='replace')[:300]}")
    return r.stdout


def omva(component, *args):
    """The report of a component, or its error."""
    r = subprocess.run([os.path.join(ROOT, "target", "release", component), *args], capture_output=True, text=True, timeout=120)
    return json.loads(r.stdout if r.returncode == 0 else r.stderr)


def packets(path):
    """Of each track: when each packet is shown, whether decoding can begin with it, and its content."""
    found = json.loads(media("ffprobe", "-show_packets", "-show_data_hash", "md5", "-show_entries",
                             "packet=stream_index,pts_time,data_hash,flags", "-of", "json", path))["packets"]
    tracks = {}
    for packet in found:
        tracks.setdefault(packet["stream_index"], []).append((float(packet["pts_time"]), packet["flags"][0], packet["data_hash"]))
    return tracks


def decoded(path):
    """A checksum of each picture, and all samples of sound."""
    pictures = media("ffmpeg", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "framemd5", "-")
    sound = media("ffmpeg", "-i", path, "-map", "0:a:0", "-f", "s32le", "-")
    return [line.split(b",")[-1] for line in pictures.splitlines() if not line.startswith(b"#")], sound


def test_copies(folder):
    def one(item):
        name, (arguments, codecs) = item
        path, copy = os.path.join(folder, name), os.path.join(folder, name + ".mp4")
        media("ffmpeg", *PICTURES, *SOUND, *arguments, path)
        report = omva("probe", path)
        found = [stream["codec_name"] for stream in report["streams"]]
        rates = [stream.get("avg_frame_rate") for stream in report["streams"]]
        wrong = [] if (found, rates) == (codecs, [29.97, None]) else [f"codecs {found}, rates {rates}"]
        report = omva("remux", path, "--output", copy)
        if "error" in report:
            return name, [*wrong, str(report)[:300]]
        if report["not_carried_over"] != ["Tags"]:
            wrong.append(f"not carried over: {report['not_carried_over']}")
        before, after = packets(path), packets(copy)
        for index, packed in before.items():
            # ffmpeg reads uncompressed sound from MP4 in packets of its own.
            if codecs[index].startswith("pcm"):
                continue
            if [packet[1:] for packet in packed] != [packet[1:] for packet in after[index]]:
                wrong.append(f"track {index}: {len(packed)} packets, and {len(after[index])} that are not all the same")
            off = max(abs(a[0] - b[0]) for a, b in zip(packed, after[index]))
            if off > 0.00101:
                wrong.append(f"track {index}: up to {off * 1000:.2f} ms off")
        (pictures, sound), (copied, heard) = decoded(path), decoded(copy)
        if pictures != copied or not pictures:
            wrong.append(f"{len(pictures)} pictures, and {len(copied)} that are not all the same")
        # Vorbis does not state how long a packet is (matroska-spec.md §5).
        missing = 64 * 4 if codecs[1] == "vorbis" else 0
        # ffmpeg has two decoders for layer II and takes the one for layer III in MP4.
        rounding = 1 << 17 if codecs[1] == "mp2" else 0
        apart = max((abs(a - b) for a, b in zip(array.array("i", sound), array.array("i", heard))), default=0) if rounding else 0
        same = apart <= rounding if rounding else sound.startswith(heard)
        if not same or not heard or not 0 <= len(sound) - len(heard) <= missing:
            wrong.append(f"{len(sound) // 4} samples of sound, and {len(heard) // 4} that are not all the same")
        rate = json.loads(media("ffprobe", "-select_streams", "v", "-show_entries", "stream=r_frame_rate,avg_frame_rate", "-of", "json", copy))
        rates = [rate["streams"][0][kind] for kind in ("r_frame_rate", "avg_frame_rate")]
        if rates != ["30000/1001"] * 2:
            wrong.append(f"rates {rates}")
        return name, wrong

    with ThreadPoolExecutor(os.cpu_count()) as pool:
        for name, wrong in pool.map(one, FILES.items()):
            check(f"copy: {name} keeps every packet, picture and sample", not wrong, "; ".join(wrong))


def test_texts(folder):
    source, text, chapters = (os.path.join(folder, name) for name in ("aac.mkv", "lines.srt", "chapters.txt"))
    for path, content in ((text, TEXT), (chapters, CHAPTERS)):
        with open(path, "w", encoding="utf-8") as f:
            f.write(content)
    path, copy, again = (os.path.join(folder, name) for name in ("texts.mkv", "texts.mp4", "texts.srt"))
    media("ffmpeg", "-i", source, "-i", text, "-i", chapters, "-map", "0", "-map", "1", "-map_metadata", "2", "-c", "copy",
          "-c:s", "srt", "-metadata:s:s:0", "language=jpn", "-metadata:s:s:0", "title=Lines", path)
    report = omva("remux", path, "--output", copy)
    check("texts: the movie is copied", report.get("verified") is True, str(report)[:300])
    media("ffmpeg", "-i", copy, "-map", "0:s", again)
    with open(again, encoding="utf-8") as f:
        # ffmpeg adds the font that the track states.
        check("texts: the subtitles are the same", re.sub("</?font[^>]*>", "", f.read()).strip() == TEXT.strip())
    shown = json.loads(media("ffprobe", "-show_chapters", "-show_format", "-show_streams", "-of", "json", copy))
    marks = [(round(float(c["start_time"]), 3), c["tags"]["title"]) for c in shown["chapters"]]
    check("texts: the chapters are the same", marks == [(0, "One"), (0.7, "Two")], str(marks))
    check("texts: the title is the same", shown["format"]["tags"].get("title") == "Example", str(shown["format"]))
    tags = shown["streams"][2]["tags"]
    check("texts: language and name are the same", (tags.get("language"), tags.get("handler_name")) == ("jpn", "Lines"), str(tags))


def test_unknown_codecs(folder):
    source, text = os.path.join(folder, "aac.mkv"), os.path.join(folder, "lines.srt")
    path, copy = os.path.join(folder, "ass.mkv"), os.path.join(folder, "ass.mp4")
    media("ffmpeg", "-i", source, "-i", text, "-map", "0", "-map", "1", "-c", "copy", "-c:s", "ass", path)
    check("unknown: probe names the codec", [s["codec_name"] for s in omva("probe", path)["streams"]] == ["h264", "aac", "ass"])
    error = omva("remux", path, "--output", copy).get("error", {})
    check("unknown: remux refuses it and says what helps", error.get("code") == "unsupported_codec" and "--without 2" in error["message"], str(error))
    report = omva("remux", path, "--output", copy, "--without", "2")
    check("unknown: the other tracks are copied", [s["codec_name"] for s in report.get("streams", [])] == ["h264", "aac"], str(report)[:300])
    check("unknown: the copy has the same pictures and sound", decoded(copy) == decoded(path))
    error = omva("remux", path, "--output", copy, "--overwrite", "--without", "0,1,2").get("error", {})
    check("unknown: a file without a track is not written", error.get("code") == "invalid_request", str(error))
    for component, name in (("extract", "ass.m4a"), ("decode", "ass.wav")):
        report = omva(component, path, "--output", os.path.join(folder, name))
        check(f"unknown: {component} takes the sound", "error" not in report, str(report)[:300])


def test_other_tracks(folder):
    """What a component leaves out neither stops it nor goes unsaid."""
    path, output = os.path.join(folder, "two.mkv"), os.path.join(folder, "two.m4a")
    media("ffmpeg", *PICTURES, *SOUND, *SOUND, "-map", "0", "-map", "1", "-map", "2", *X264, "-c:a:0", "dca", "-strict", "-2",
          "-ac:a:0", "2", "-c:a:1", "aac", "-disposition:a:0", "default", "-disposition:a:1", "0", path)
    error = omva("extract", path, "--output", output).get("error", {})
    check("others: extract refuses DTS", error.get("code") == "unsupported_codec", str(error))
    report = omva("extract", path, "--track", "2", "--output", output)
    check("others: extract takes the sound behind it", report.get("verified") is True, str(report)[:300])
    copy = os.path.join(folder, "two.mp4")
    omva("remux", path, "--without", "1", "--output", copy)
    shown = json.loads(media("ffprobe", "-show_entries", "stream=codec_name:stream_disposition=default", "-of", "json", copy))["streams"]
    check("others: the sound that is left is played", [s["disposition"]["default"] for s in shown] == [1, 1], str(shown))
    source = os.path.join(folder, "aac.mkv")
    for name, arguments in (("sound", ["--gain", "-3"]), ("size", ["--size", "x60"])):
        report = omva("convert", source, *arguments, "--output", os.path.join(folder, f"other-{name}.mp4"))
        check(f"others: convert ({name}) says what it leaves out", report.get("not_carried_over") == ["Tags"], str(report)[:600])


def test_components(folder):
    """What the components do with a file is what they do with the same movie in MP4."""
    path, copy = os.path.join(folder, "aac.mkv"), os.path.join(folder, "aac.mkv.mp4")
    wav = [os.path.join(folder, name) for name in ("a.wav", "b.wav")]
    for source, output in zip((path, copy), wav):
        omva("decode", source, "--output", output)
    for name, command in (
        ("cut", ["cut", "{}", "--start", "0.43", "--end", "1.2", "--output"]),
        ("convert", ["convert", "{}", "--size", "x60", "--gain", "-3", "--output"]),
        ("join", ["join", "{}", "{}", "--output"]),
        ("frame", ["frame", "{}", "--time", "0.9", "--output"]),
        ("extract", ["extract", "{}", "--output"]),
        ("decode", ["decode", "{}", "--output"]),
    ):
        results = []
        for source, end in ((path, "1"), (copy, "2")):
            output = os.path.join(folder, name + end + {"frame": ".png", "extract": ".m4a", "decode": ".wav"}.get(name, ".mp4"))
            report = omva(*(part.format(source) for part in command), output)
            if "error" in report:
                results.append(str(report)[:300])
            elif name in ("frame", "decode"):
                with open(output, "rb") as f:
                    results.append(f.read())
            else:
                tracks = packets(output)
                results.append([[(round(time, 2), key, content) for time, key, content in tracks[index]] for index in sorted(tracks)])
        check(f"components: {name} gives the same as with MP4", results[0] == results[1] and not isinstance(results[0], str),
              "; ".join(str(result)[:200] for result in results))
    for name in ("black", "analyze"):
        reports = [omva(name, source) for source in (path, copy)]
        check(f"components: {name} reads it", "error" not in reports[0], str(reports[0])[:300])


def test_cut_short(folder):
    def half(name):
        with open(os.path.join(folder, name), "rb") as f:
            data = f.read()
        path = os.path.join(folder, "half-" + name)
        with open(path, "wb") as f:
            f.write(data[:len(data) // 2])
        return path

    error = omva("probe", half("aac.mkv")).get("error", {})
    check("cut short: a finished file is refused", error.get("code") == "truncated", str(error))
    path, copy = half("live.mkv"), os.path.join(folder, "half.mp4")
    report = omva("remux", path, "--output", copy)
    check("cut short: a recording is read", report.get("verified") is True, str(report)[:300])
    whole, part = packets(os.path.join(folder, "live.mkv")), packets(copy)
    for index, name in enumerate(("pictures", "sound")):
        contents = [[packet[2] for packet in tracks[index]] for tracks in (whole, part)]
        check(f"cut short: the {name} are those of the recording", contents[0][:len(contents[1])] == contents[1] and len(contents[1]) > 5)


def main():
    with tempfile.TemporaryDirectory() as folder:
        for group in (test_copies, test_texts, test_unknown_codecs, test_other_tracks, test_components, test_cut_short):
            try:
                group(folder)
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
