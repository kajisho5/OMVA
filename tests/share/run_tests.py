#!/usr/bin/env python3
"""The sections of share together have to be the sound that ffmpeg decodes, and a
subtitle that an agent writes for its section has to appear in the movie when the
sound plays that it belongs to.

ffmpeg makes files with bursts of a tone, share divides them, and this program does the
work of the agents: it looks for the bursts in the sound of each section and writes a
subtitle for each. convert adds the result, and ffmpeg reads when the subtitles appear.

    python3 tests/share/run_tests.py          # all cases
    python3 tests/share/run_tests.py -k mov   # cases whose name contains "mov"

Exit status: 0 all cases passed, 1 at least one failed, 2 a tool is missing.
"""
import argparse
import array
import json
import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
RELEASE = os.path.join(ROOT, "target", "release")

# When the bursts begin and end, in seconds of the sound.
BURSTS = [(0.3, 1.1), (1.9, 3.2), (4.0, 4.6), (5.5, 7.4), (8.1, 9.0), (9.8, 11.3)]
LENGTH = 12.3
TONE = "aevalsrc='0.3*sin(2*PI*600*t)*({})':s={{rate}}:d={}".format("+".join(f"between(t,{a},{b})" for a, b in BURSTS), LENGTH)
VIDEO = ["-f", "lavfi", "-i", f"testsrc2=size=320x180:rate=30:duration={LENGTH + 1}"]
H264 = ["-c:v", "libx264", "-preset", "ultrafast", "-g", "30"]
AAC = ["-c:a", "aac", "-b:a", "128k"]

# name: the ending, the sample rate, the inputs in front of the sound, how late it is, and the encoding
CASES = {
    "mp4": ("mp4", 48000, VIDEO, 0, [*H264, *AAC]),
    "mp4 with late sound": ("mp4", 48000, VIDEO, 0.75, [*H264, *AAC]),
    "mov at 44.1 kHz in two channels": ("mov", 44100, VIDEO, 0.2, [*H264, *AAC, "-ac", "2"]),
    "fragments": ("mp4", 48000, VIDEO, 0.5, [*H264, *AAC, "-movflags", "frag_keyframe+empty_moov+delay_moov"]),
    "m4a": ("m4a", 32000, [], 0, AAC),
    "mp3": ("mp3", 44100, [], 0, ["-c:a", "libmp3lame", "-b:a", "128k"]),
    "wav with 16 bits": ("wav", 16000, [], 0, ["-c:a", "pcm_s16le"]),
    "wav with 24 bits in two channels": ("wav", 48000, [], 0, ["-c:a", "pcm_s24le", "-ac", "2"]),
}


def run(*command):
    result = subprocess.run(command, capture_output=True, encoding="utf-8")
    if result.returncode:
        raise AssertionError(f"{' '.join(command[:4])} ...: {result.stderr.strip()[:500]}")
    return result.stdout


def ours(component, *arguments):
    return json.loads(run(os.path.join(RELEASE, component), *arguments))


def samples(path, *options):
    """What ffmpeg decodes: the samples of 16 bits."""
    result = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, *options, "-map", "a:0", "-f", "s16le", "-c:a", "pcm_s16le", "-"],
                            capture_output=True, check=True)
    return array.array("h", result.stdout)


def bursts(path):
    """When the bursts of a WAV file begin and end."""
    info = json.loads(run("ffprobe", "-v", "error", "-show_entries", "stream=sample_rate,channels", "-of", "json", path))["streams"][0]
    rate, channels = int(info["sample_rate"]), info["channels"]
    loud = [i / rate for i, x in enumerate(samples(path)[::channels]) if abs(x) > 1500]
    found = []
    for at in loud:
        if found and at - found[-1][1] < 0.2:
            found[-1][1] = at
        else:
            found.append([at, at])
    return found


def stated(at):
    at = round(at * 1000)
    return "%02d:%02d:%02d,%03d" % (at // 3600000, at // 60000 % 60, at // 1000 % 60, at % 1000)


def check(name):
    ending, rate, before, late, encoding = CASES[name]
    source, job, lines = f"in.{ending}", "job", "all.srt"
    offset = ["-itsoffset", str(late)] if late else []
    run("ffmpeg", "-nostdin", "-v", "error", *before, *offset, "-f", "lavfi", "-i", TONE.format(rate=rate), *encoding, source)
    plan = ours("share", "plan", source, "--job", job, "--seconds", "4")
    assert len(plan["sections"]) == 3, plan["sections"]
    assert not any(section["in_sound"] for section in plan["sections"]), plan["sections"]

    # Without a gap and without overlapping. At the end, ffmpeg plays the last frame of AAC
    # to its end, where the file states an earlier one.
    whole = samples(source)
    parts = [samples(f"{job}/sounds/{number}.wav") for number in (1, 2, 3)]
    together = sum(parts, array.array("h"))
    difference = max((abs(a - b) for a, b in zip(whole, together)), default=0)
    more = (len(whole) - len(together)) // plan["channels"]
    is_aac = "aac" in encoding
    assert 0 <= more < (1024 if is_aac else 1) and difference <= 1, f"{len(together)} samples instead of {len(whole)}, up to {difference} apart"
    if ending != "wav":
        ours("decode", source, "--output", "whole.wav")
        assert samples("whole.wav") == together, "the sections are not what decode writes"

    count = 0
    while (got := ours("share", "take", job, "--worker", f"agent {count % 2}"))["state"] == "taken":
        found = bursts(got["sound"])
        with open(got["write_subtitles_to"], "w", encoding="utf-8") as f:
            for number, (start, end) in enumerate(found, 1):
                f.write(f"{number}\n{stated(start)} --> {stated(end)}\n字幕 {got['section']['number']}\n\n")
        done = ours("share", "done", job, "--claim", got["claim"], "--subtitles", got["write_subtitles_to"])
        assert done["accepted"] and done["sound_without_subtitles"] == [], done
        count += 1
    assert (count, got["state"]) == (3, "finished"), (count, got)
    merged = ours("share", "merge", job, "--output", lines)
    assert merged["subtitles"] == len(BURSTS) and merged["joints_in_sound"] == [], merged
    if not before:
        shown = lines
    else:
        shown = "out.mp4"
        ours("convert", source, "--subtitles", lines, "--output", shown)
    packets = json.loads(run("ffprobe", "-v", "error", "-select_streams", "s:0", "-show_entries", "packet=pts_time,duration_time,size", "-of", "json", shown))["packets"]
    # Between the subtitles, a track has samples without text.
    times = [(float(p["pts_time"]), float(p["pts_time"]) + float(p["duration_time"])) for p in packets if int(p["size"]) > 2]
    wrong = [(a, b) for a, b in zip(times, BURSTS) if abs(a[0] - b[0] - late) > 0.02 or abs(a[1] - b[1] - late) > 0.02]
    assert len(times) == len(BURSTS) and not wrong, f"{times} instead of {BURSTS} and {late} s"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("-k", default="", help="run only the cases whose name contains this")
    args = parser.parse_args()
    missing = [tool for tool in ("ffmpeg", "ffprobe") if not shutil.which(tool)]
    missing += [name for name in ("share", "decode", "convert") if not os.path.exists(os.path.join(RELEASE, name))]
    if missing:
        print(f"missing: {', '.join(missing)}")
        return 2
    names = [name for name in CASES if args.k in name]
    failures = 0
    for name in names:
        with tempfile.TemporaryDirectory() as work:
            os.chdir(work)
            try:
                check(name)
                print(f"PASS {name}")
            except (AssertionError, subprocess.CalledProcessError, KeyError, ValueError) as e:
                failures += 1
                print(f"FAIL {name}: {type(e).__name__} {e}")
            os.chdir(ROOT)
    print(f"{len(names) - failures} of {len(names)} cases passed")
    return 1 if failures or not names else 0


if __name__ == "__main__":
    sys.exit(main())
