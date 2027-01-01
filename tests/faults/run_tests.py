#!/usr/bin/env python3
"""Acceptance tests of `faults` (docs/faults-spec.md).

The files are made here, so that it is known which faults they have and where. ffmpeg
writes them, and its own detectors are asked as well where it has one.

Run: python3 tests/faults/run_tests.py   (needs target/release and ffmpeg)
"""
import csv
import io
import json
import math
import os
import re
import struct
import subprocess
import sys
import tempfile
import wave
import xml.etree.ElementTree as ET

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
FAULTS = os.path.join(ROOT, "target/release/faults")
FAILURES = []


def check(name, is_right, detail=""):
    print(f"[{'OK ' if is_right else 'FAIL'}] {name} {'' if is_right else detail}")
    if not is_right:
        FAILURES.append(name)


def run(*arguments):
    return subprocess.run([FAULTS, *arguments], capture_output=True, text=True, timeout=300)


def report(*arguments):
    result = run(*arguments)
    if result.returncode:
        check(f"faults {arguments}", False, result.stderr)
        return {"faults": [], "summary": {}, "not_examined": [], "checks": [], "input": {}}
    return json.loads(result.stdout)


def ffmpeg(*arguments):
    result = subprocess.run(["ffmpeg", "-hide_banner", "-y", *arguments], capture_output=True, text=True, timeout=300)
    if result.returncode:
        raise RuntimeError(result.stderr[-2000:])
    return result.stderr


def found(result, kind):
    return [fault for fault in result["faults"] if fault["kind"] == kind]


def kinds(result):
    return sorted({fault["kind"] for fault in result["faults"]})


def near(values, expected, tolerance):
    return len(values) == len(expected) and all(abs(a - b) <= tolerance for a, b in zip(values, expected))


def places(faults):
    return [time for fault in faults for time in (fault["start"], fault["end"])]


def write_wav(path, channels, rate=48000, width=2):
    """`channels` are functions of the number of the sample, which return -1 to 1."""
    full = (1 << (8 * width - 1)) - 1
    data = bytearray()
    for index in range(rate * 6):
        for channel in channels:
            value = max(-full - 1, min(full, round(channel(index / rate) * full)))
            data += struct.pack("<i", value)[:width]
    with wave.open(path, "wb") as file:
        file.setnchannels(len(channels))
        file.setsampwidth(width)
        file.setframerate(rate)
        file.writeframes(bytes(data))
    return path


def sine(frequency, level=0.5):
    return lambda t: level * math.sin(2 * math.pi * frequency * t)


def during(start, end, inside, outside):
    return lambda t: inside(t) if start <= t < end else outside(t)


def sound(folder):
    nothing = lambda t: 0.0
    for width in (2, 3):
        name = os.path.join(folder, f"right{width}.wav")
        result = report(write_wav(name, [sine(440), sine(550)], width=width))
        check(f"{width * 8} bits: sound without faults has none", result["faults"] == [] and result["not_examined"] == [], result)
        check(f"{width * 8} bits: all samples are examined", result["summary"].get("samples_examined") == 2 * 6 * 48000, result["summary"])

        # A cosine is loud at the border, so that the place is known to the sample.
        tone = lambda t: 0.5 * math.cos(2 * math.pi * 1000 * t)
        name = os.path.join(folder, f"silent{width}.wav")
        result = report(write_wav(name, [during(1, 4, nothing, tone), sine(550)], width=width))
        faults = found(result, "silent_channel")
        check(f"{width * 8} bits: a silent channel", kinds(result) == ["silent_channel"] and near(places(faults), [1, 4], 1e-4)
              and [fault["channel"] for fault in faults] == [0], result["faults"])

    path = write_wav(os.path.join(folder, "both.wav"), [during(1, 4, nothing, tone), during(1, 4, nothing, tone)])
    result = report(path)
    check("silence in both channels is one finding", near(places(found(result, "silence")), [1, 4], 1e-4) and not found(result, "silent_channel"), result)
    check("equal channels", len(found(result, "identical_channels")) == 1, result)
    check("a shorter part than asked for is not reported", kinds(report(path, "--min-duration", "3.1")) == ["identical_channels"])

    path = os.path.join(folder, "clipped.wav")
    result = report(write_wav(path, [sine(100), during(2, 3, sine(100, 1.5), sine(100))]))
    faults = found(result, "clipping")
    # 1.5 sin(x) is above 1 for 53.5 % of the time.
    check("clipped sound", len(faults) == 1 and faults[0]["channel"] == 1 and near(places(faults), [2.00116, 2.99884], 1e-3)
          and abs(faults[0]["value"] / 48000 - (1 - 2 * math.asin(1 / 1.5) / math.pi)) < 0.01, result)
    check("a sine at full scale is not clipped", kinds(report(write_wav(path, [sine(997, 1.0), sine(550)]))) == [])

    # 20 bits in 24, as decode writes them.
    path = os.path.join(folder, "twenty.wav")
    loud = [max(-1, min(1, 1.5 * math.sin(2 * math.pi * 100 * i / 48000))) for i in range(48000)]
    data = b"".join((max(-2 ** 19, min(2 ** 19 - 1, round(x * 2 ** 19))) << 4).to_bytes(3, "little", signed=True) for x in loud)
    extension = struct.pack("<HHI", 22, 20, 4) + b"\x01\0\0\0\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71"
    header = struct.pack("<HHIIHH", 0xFFFE, 1, 48000, 144000, 3, 24) + extension
    with open(path, "wb") as file:
        file.write(b"RIFF" + struct.pack("<I", 4 + 8 + len(header) + 8 + len(data)) + b"WAVEfmt " + struct.pack("<I", len(header)) + header
                   + b"data" + struct.pack("<I", len(data)) + data)
    faults = found(report(path), "clipping")
    check("bits that do not count", [fault["value"] for fault in faults] == [sum(abs(x) > 1 - 2 ** -20 for x in loud)], faults)

    path = os.path.join(folder, "short.mp3")
    ffmpeg("-i", os.path.join(folder, "both.wav"), "-b:a", "128k", path)
    with open(path, "rb") as file:
        content = file.read()
    with open(path, "wb") as file:
        file.write(content[:len(content) // 2])
    result = run(path)
    said = json.loads(result.stdout)["input"].get("missing_frames", 0) if result.returncode == 0 else 1
    check("an MP3 that was cut is not passed over in silence", said > 0, result.stdout[:400])
    path = os.path.join(folder, "more.wav")
    with open(os.path.join(folder, "both.wav"), "rb") as source, open(path, "wb") as file:
        file.write(source.read() + b"abc")
    check("bytes behind the sound are named", report(path)["input"]["unrecognized_bytes"] == 3)

    path = os.path.join(folder, "phase.wav")
    write_wav(path, [sine(440), during(1, 5, sine(440, -0.4), sine(440, 0.3))])
    result = report(path)
    check("opposite phase", kinds(result) == ["opposite_phase"] and near(places(found(result, "opposite_phase")), [1, 5], 1e-6), result)
    log = ffmpeg("-i", path, "-af", "aphasemeter=video=0:phasing=1:duration=2:angle=150", "-f", "null", "-")
    theirs = [float(x) for x in re.findall(r"out_phase_(?:start|end): ([\d.]+)", log)]
    check("ffmpeg finds it, too", near(theirs, [1, 5], 0.1), log[-600:])

    six = os.path.join(folder, "six.wav")
    result = report(write_wav(six, [sine(300 + 100 * i) if i != 3 else nothing for i in range(6)]))
    faults = found(result, "silent_channel")
    check("one of six channels is silent", [fault["channel"] for fault in faults] == [3] and near(places(faults), [0, 6], 1e-6), result)
    check("what is not compared with more than two channels is named",
          sorted(item["kind"] for item in result["not_examined"]) == ["identical_channels", "opposite_phase"], result["not_examined"])
    for name in ("six.flac", "silent.mp3"):
        source = six if name.startswith("six") else os.path.join(folder, "silent2.wav")
        other = os.path.join(folder, name)
        ffmpeg("-i", source, other)
        result = report(other)
        faults = found(result, "silent_channel")
        channel, times = (3, [0, 6]) if source == six else (0, [1, 4])
        check(f"{name}: the same", [fault["channel"] for fault in faults] == [channel] and near(places(faults), times, 0.06), result["faults"])
    other = os.path.join(folder, "six.m4a")
    ffmpeg("-i", six, "-c:a", "aac", other)
    result = report(other)
    check("sound that cannot be decoded is named", [item["kind"] for item in result["not_examined"]] == ["sound"]
          and result["summary"].get("samples_examined") == 0, result)


def pictures(folder):
    moving = "testsrc2=s=320x240:r={}:d=8"
    path = os.path.join(folder, "right.mp4")
    ffmpeg("-f", "lavfi", "-i", moving.format("30000/1001"), "-f", "lavfi", "-i", "sine=500:d=8.008", "-c:v", "libx264", "-c:a", "aac", "-shortest", path)
    result = report(path)
    check("a movie without faults has none", result["faults"] == [] and result["not_examined"] == [], result)
    check("all pictures are examined", result["summary"].get("pictures_examined") == 240, result["summary"])
    for name in ("right.mkv", "right.ts", "right.mov"):
        other = os.path.join(folder, name)
        ffmpeg("-i", path, "-c", "copy", other)
        result = report(other)
        # The sound of ffmpeg's transport stream begins earlier, with the run-up of the encoder.
        check(f"{name}: none either", result["faults"] == [], result["faults"])
    # Times that were rounded to milliseconds, in a file that counts finer.
    other = os.path.join(folder, "rounded.mp4")
    ffmpeg("-i", os.path.join(folder, "right.mkv"), "-c", "copy", "-video_track_timescale", "90000", other)
    result = report(other)
    check("times that were milliseconds: none either", result["faults"] == [], result["faults"])

    # The filter repeats the picture 49, so that it is shown 76 times.
    still = os.path.join(folder, "still.mp4")
    ffmpeg("-f", "lavfi", "-i", moving.format(25), "-vf", "loop=75:1:50,trim=end=8", "-c:v", "libx264", "-crf", "4", still)
    result = report(still)
    log = ffmpeg("-i", still, "-vf", "freezedetect=n=0.001:d=2", "-f", "null", "-")
    theirs = [float(x) for x in re.findall(r"freeze_(?:start|end): ([\d.]+)", log)]
    ours = places(found(result, "still_picture"))
    check("a still picture, where ffmpeg finds it", kinds(result) == ["still_picture"] and len(ours) == 2 and near(theirs, ours, 0.041)
          and near(ours, [49 / 25, 125 / 25], 1e-3), (ours, theirs))
    ending = os.path.join(folder, "ending.mp4")
    ffmpeg("-i", still, "-t", "5", "-c:v", "libx264", "-crf", "4", ending)
    other = places(found(report(ending), "still_picture"))
    check("a movie that ends with a still picture", near(other, [49 / 25, 5], 0.041), other)
    check("a longer minimum leaves it out", report(still, "--min-duration=3.5")["faults"] == [])

    hevc = os.path.join(folder, "still-hevc.mp4")
    ffmpeg("-i", still, "-c:v", "libx265", "-crf", "4", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1", hevc)
    other = places(found(report(hevc), "still_picture"))
    check("the same in HEVC with 10 bits", near(other, ours, 0.041), other)

    uneven = os.path.join(folder, "uneven.mp4")
    ffmpeg("-f", "lavfi", "-i", moving.format(25), "-vf", "select='not(between(n,100,103))'", "-fps_mode", "vfr", "-c:v", "libx264", uneven)
    faults = found(report(uneven), "uneven_times")
    check("uneven times, and where", len(faults) == 1 and faults[0]["value"] == 1 and near(places(faults)[:1], [99 / 25], 1e-3), faults)
    other = os.path.join(folder, "gap.mkv")
    ffmpeg("-f", "lavfi", "-i", moving.format("30000/1001"), "-vf", "select='not(eq(n,100))'", "-fps_mode", "vfr", "-c:v", "libx264", other)
    faults = found(report(other), "uneven_times")
    check("a gap between times that were rounded", len(faults) == 1 and faults[0]["value"] == 1 and near(places(faults)[:1], [99 * 1.001 / 30], 2e-3), faults)
    log = ffmpeg("-i", uneven, "-vf", "vfrdet", "-f", "null", "-")
    check("ffmpeg says so, too", re.search(r"VFR:0\.0*[1-9]", log) is not None, log[-400:])

    apart = os.path.join(folder, "apart.mp4")
    ffmpeg("-f", "lavfi", "-i", moving.format(25), "-itsoffset", "0.5", "-f", "lavfi", "-i", "sine=500:d=6", "-c:v", "libx264", "-c:a", "aac", apart)
    faults = found(report(apart), "length_difference")
    check("sound that begins later and ends earlier", near([fault["value"] for fault in faults], [0.5, -1.5], 0.03), faults)
    check("a limit that allows it", found(report(apart, "--length-difference", "2"), "length_difference") == [])

    # Two tracks of pictures, and a second sound that begins late and has a silent channel.
    more = os.path.join(folder, "more.mp4")
    ffmpeg("-i", path, "-i", still, "-itsoffset", "0.5", "-i", os.path.join(folder, "silent2.wav"), "-map", "0", "-map", "1", "-map", "2",
           "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", more)
    result = report(more)
    check("the second sound is examined, too, at its time", near(places(found(result, "silent_channel")), [1.5, 4.5], 0.05)
          and {fault["track_index"] for fault in result["faults"]} == {3}, result["faults"])
    check("a second track of pictures is named", [(item["kind"], item["track_index"]) for item in result["not_examined"]] == [("pictures", 2)],
          result["not_examined"])

    # What moves lies in the part that the stream says not to show.
    hidden = os.path.join(folder, "hidden.mp4")
    ffmpeg("-f", "lavfi", "-i", "color=gray:s=160x240:r=25:d=4", "-f", "lavfi", "-i", "testsrc2=s=160x240:r=25:d=4", "-filter_complex", "hstack",
           "-c:v", "libx264", "-crf", "4", "-bsf:v", "h264_metadata=crop_right=160", hidden)
    check("only what is shown counts", near(places(found(report(hidden), "still_picture")), [0, 4], 1e-3), report(hidden)["faults"])

    data = os.path.join(folder, "attached.mkv")
    ffmpeg("-i", path, "-c", "copy", "-attach", os.path.join(ROOT, "LICENSE"), "-metadata:s:t", "mimetype=text/plain", data)
    check("what was left out of a foreign file is named", report(data)["input"].get("left_out"), report(data)["input"])

    # Nothing can decode these pictures yet, but their times are known.
    prores = os.path.join(folder, "prores.mov")
    ffmpeg("-i", apart, "-c:v", "prores_ks", "-c:a", "copy", prores)
    result = report(prores)
    check("pictures that cannot be decoded are named", [item["kind"] for item in result["not_examined"]] == ["still_picture"]
          and result["summary"].get("pictures_examined") == 0 and len(found(result, "length_difference")) == 2, result)


def notations(folder):
    path = os.path.join(folder, "phase.wav")
    result = report(path)
    tree = ET.fromstring(run(path, "--format", "xml").stdout)
    check("XML says the same", [fault.get("kind") for fault in tree.iter("fault")] == [fault["kind"] for fault in result["faults"]]
          and tree.get("component") == "faults", ET.tostring(tree)[:400])
    rows = list(csv.reader(io.StringIO(run(path, "--format", "csv").stdout)))
    check("the checks in CSV are those of the registry", all(row[2] == row[3] and row[4] == "true" for row in rows if row[0] == "check"), rows)
    check("CSV says the same", [row[1] for row in rows if row[0] == "fault"] == [fault["kind"] for fault in result["faults"]], rows)
    summary = result["summary"]
    check("the summary counts", summary["fault_count"] == len(result["faults"]) and summary["opposite_phase"] == 1, summary)


def errors(folder):
    path = os.path.join(folder, "right.mp4")
    for arguments, code, exit_code in [
        ((os.path.join(folder, "none.mp4"),), "file_not_found", 1),
        ((path, "--threshold", "3"), "invalid_range", 1),
        ((path, "--min-duration", "nan"), "invalid_range", 1),
        ((path, "--still-difference=2"), "invalid_range", 1),
        ((path, "--loud"), "usage", 2),
        ((), "usage", 2),
    ]:
        result = run(*arguments)
        answer = json.loads(result.stderr)["error"]["code"] if result.stderr else None
        check(f"{code}: {arguments[1:]}", (answer, result.returncode, result.stdout) == (code, exit_code, ""), result.stderr)
    with open(path, "rb") as file:
        content = bytearray(file.read())
    at = content.index(b"mdat") + len(content) // 3
    content[at:at + 400] = bytes(400)
    broken = os.path.join(folder, "broken.mp4")
    with open(broken, "wb") as file:
        file.write(content)
    result = run(broken)
    check("a damaged movie is an error", result.returncode == 1 and not result.stdout, result.stdout[:300])


def main():
    with tempfile.TemporaryDirectory() as folder:
        for test in (sound, pictures, notations, errors):
            test(folder)
    print(f"{len(FAILURES)} failures: {FAILURES}" if FAILURES else "all passed")
    sys.exit(bool(FAILURES))


if __name__ == "__main__":
    main()
