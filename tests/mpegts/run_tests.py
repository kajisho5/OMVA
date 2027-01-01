#!/usr/bin/env python3
"""Acceptance tests for reading MPEG transport streams (docs/mpegts-spec.md).

ffmpeg writes streams with the codecs of broadcasts, discs and recorders. OMVA turns
them into MP4 and MKV. ffmpeg reads both sides: every picture and sample of sound has to
be the same, and the sound as far from the picture as before. The unit tests in
src/transport_tests.rs check the rules on streams that are put together packet by packet.

Run: python3 tests/mpegts/run_tests.py   (expects target/release built)
"""
import json
import os
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
FAILURES = []
PICTURES = ["-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30000/1001:duration=2"]
SOUND = ["-f", "lavfi", "-i", "sine=440:sample_rate=48000:duration=2"]
X264 = ["-c:v", "libx264", "-g", "24", "-bf", "3", "-pix_fmt", "yuv420p"]
X265 = ["-c:v", "libx265", "-x265-params", "log-level=error:bframes=3:keyint=24:open-gop=1"]
MPEG2 = ["-c:v", "mpeg2video", "-bf", "2", "-g", "12", "-b:v", "2M"]
DISC = ["-mpegts_m2ts_mode", "1", "-f", "mpegts"]
# Name: the arguments of ffmpeg behind the pictures and the sound, and the codecs that
# probe states.
FILES = {
    "aac.ts": ([*X264, "-c:a", "aac"], ["h264", "aac"]),
    "ac3.m2ts": ([*X264, "-c:a", "ac3", "-ac", "6", *DISC], ["h264", "ac3"]),
    "eac3.ts": ([*X264, "-c:a", "eac3"], ["h264", "eac3"]),
    "mp3.ts": ([*X264, "-c:a", "libmp3lame", "-ar", "44100"], ["h264", "mp3"]),
    "lines.ts": ([*X264, "-x264-params", "interlaced=1:open-gop=1", "-c:a", "aac"], ["h264", "aac"]),
    "slices.ts": ([*X264, "-x264-params", "slices=4", "-c:a", "aac"], ["h264", "aac"]),
    "hevc.ts": ([*X265, "-c:a", "aac"], ["hevc", "aac"]),
    "hevc10.ts": ([*X265, "-pix_fmt", "yuv420p10le", "-c:a", "ac3"], ["hevc", "ac3"]),
    "mpeg2.ts": ([*MPEG2, "-c:a", "mp2"], ["mpeg2video", "mp2"]),
    "wide.ts": ([*MPEG2, "-s", "720x480", "-aspect", "16:9", "-flags", "+ildct+ilme", "-c:a", "ac3"], ["mpeg2video", "ac3"]),
    "mpeg1.ts": (["-c:v", "mpeg1video", "-bf", "2", "-c:a", "mp2"], ["mpeg1video", "mp2"]),
}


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


def decoded(path):
    """A checksum of each picture, and of each part of the sound."""
    def sums(*args):
        lines = media("ffmpeg", "-i", path, *args, "-f", "framemd5", "-").splitlines()
        return [line.split(b",")[-1].strip() for line in lines if not line.startswith(b"#")]
    return sums("-map", "0:v:0", "-fps_mode", "passthrough"), sums("-map", "0:a:0", "-c:a", "pcm_s16le")


def times(path):
    """When each picture and each frame of sound is played, in the order of time."""
    found = json.loads(media("ffprobe", "-show_packets", "-show_entries", "packet=codec_type,pts_time", "-of", "json", path))["packets"]
    return [sorted(float(packet["pts_time"]) for packet in found if packet["codec_type"] == kind) for kind in ("video", "audio")]


def compressed(path):
    """A checksum of each frame of sound as it is stored. ffmpeg adds noise to decoded AC-3."""
    found = json.loads(media("ffprobe", "-select_streams", "a:0", "-show_packets", "-show_data_hash", "md5",
                             "-show_entries", "packet=data_hash", "-of", "json", path))["packets"]
    return [packet["data_hash"] for packet in found]


def is_part(part, whole):
    """Whether `part` has nothing but elements of `whole`, in the same order."""
    rest = iter(whole)
    return all(element in rest for element in part)


def apart(before, after):
    """How much longer or shorter after one time than after another `before` is in front of `after`."""
    distances = [b - a for old, new in zip(before, after) for b, a in zip(old, new)]
    return max(distances) - min(distances)


def each(function, items):
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        yield from pool.map(function, items)


def test_copies(folder):
    def one(item):
        name, (arguments, codecs) = item
        path, wrong = os.path.join(folder, name), []
        media("ffmpeg", *PICTURES, *SOUND, *arguments, path)
        report = omva("probe", path)
        found = [stream["codec_name"] for stream in report["streams"]]
        if (found, report["format"]["format_name"], report["streams"][0]["avg_frame_rate"]) != (codecs, "mpegts", 29.97):
            wrong.append(str(report)[:300])
        (pictures, sound), before = decoded(path), times(path)
        for end in (".mp4", ".mkv"):
            copy = path + end
            report = omva("remux", path, "--output", copy)
            if report.get("not_carried_over") != ["PID 17: names of the services (SDT)"]:
                wrong.append(f"{end}: {str(report)[:300]}")
                continue
            (copied, heard), after = decoded(copy), times(copy)
            if pictures != copied or not pictures:
                wrong.append(f"{end}: {len(pictures)} pictures, and {len(copied)} that are not all the same")
            # ffmpeg decodes layer II in MP4 with another decoder, whose samples differ by rounding.
            is_rounded = codecs[1] == "mp2" and end == ".mp4"
            if len(sound) != len(heard) or not sound or (sound != heard and not is_rounded):
                wrong.append(f"{end}: {len(sound)} frames of sound, and {len(heard)} that are not all the same")
            # MKV has times in whole milliseconds.
            off = apart(before, after)
            if [len(part) for part in before] != [len(part) for part in after] or off > (0.0011 if end == ".mkv" else 0.00003):
                wrong.append(f"{end}: the times are up to {off * 1000:.3f} ms off")
        return name, wrong

    for name, wrong in each(one, FILES.items()):
        check(f"copy: {name} keeps every picture, sample and time", not wrong, "; ".join(wrong))


def test_recordings(folder):
    """Recordings begin and end anywhere, and a receiver may get a packet twice or not at all."""
    def one(name):
        path, wrong = os.path.join(folder, name), []
        with open(path, "rb") as f:
            d = f.read()
        size = 192 if name.endswith("m2ts") else 188
        count = len(d) // size

        def remux(kind, content, end=".mp4"):
            part = os.path.join(folder, f"{kind}-{name}")
            with open(part, "wb") as f:
                f.write(content)
            return omva("remux", part, "--output", part + end), part + end

        # ffmpeg 9.1 takes the second packet for content and damages a picture.
        k = next(k for k in range(count // 2, count) if d[k * size + size - 188 + 1] & 0x5F in (1, 0x10) and d[k * size + size - 188 + 3] & 0x30 == 0x10)
        report, copy = remux("twice", d[:(k + 1) * size] + d[k * size:])
        if "error" in report or decoded(copy) != decoded(path + ".mp4"):
            wrong.append(f"twice: {str(report)[:200]}")
        report, _ = remux("lost", d[:k * size] + d[(k + 1) * size:])
        if report.get("error", {}).get("code") != "truncated":
            wrong.append(f"lost: {str(report)[:200]}")
        report, _ = remux("joined", d + d)
        if "one behind the other" not in report.get("error", {}).get("message", ""):
            wrong.append(f"joined: {str(report)[:200]}")

        whole, packets = decoded(path + ".mp4"), compressed(path + ".mp4")
        for kind, content, end in (("begun", d[count // 3 * size:], ".mkv"), ("ended", d[:count * 3 // 5 * size + 50], ".mp4")):
            report, copy = remux(kind, content, end)
            # With reference pictures in front of the first one, MKV cannot hide them.
            if kind == "begun" and report.get("error", {}).get("code") == "unsupported_edit_list" and name == "lines.ts":
                report, copy = remux(kind, content)
            if "error" in report:
                wrong.append(f"{kind}: {str(report)[:300]}")
                continue
            # Everything that is left is as it was. What is missing at the end need not be
            # shown last.
            pictures, sound = decoded(copy)[0], compressed(copy)
            expected = whole[0][-len(pictures):] if kind == "begun" else whole[0][:len(pictures) + 3]
            if not is_part(pictures, expected) or len(pictures) < 20:
                wrong.append(f"{kind}: {len(pictures)} pictures that are not all the same")
            if sound != (packets[-len(sound):] if kind == "begun" else packets[:len(sound)]) or len(sound) < 20:
                wrong.append(f"{kind}: {len(sound)} frames of sound that are not all the same")
        return name, wrong

    for name, wrong in each(one, [name for name, (_, codecs) in FILES.items() if codecs[1] != "mp2"]):
        check(f"recording: {name} keeps what is there, and says what is not", not wrong, "; ".join(wrong))


def test_descriptions(folder):
    """The boxes with the parameters of the codecs are those that ffmpeg writes."""
    for name, typ in (("aac.ts", b"avcC"), ("hevc.ts", b"hvcC"), ("hevc10.ts", b"hvcC"), ("ac3.m2ts", b"dac3"), ("eac3.ts", b"dec3")):
        path = os.path.join(folder, name)
        tag = ["-tag:v", "hvc1"] if typ == b"hvcC" else []
        media("ffmpeg", "-i", path, "-c", "copy", *tag, path + "-ffmpeg.mp4")
        found = []
        for copy in (path + ".mp4", path + "-ffmpeg.mp4"):
            with open(copy, "rb") as f:
                d = f.read()
            at = d.index(typ)
            found.append(d[at:at - 4 + int.from_bytes(d[at - 4:at], "big")])
        check(f"description: {typ.decode()} of {name}", found[0] == found[1], f"{found[0].hex()} {found[1].hex()}")


def test_components(folder):
    """Every component that reads movies reads these."""
    path, out = os.path.join(folder, "aac.ts"), lambda name: os.path.join(folder, name)
    for component, *args in (
        ("cut", path, "--start", "0.5", "--end", "1.5", "--output", out("cut.mp4")),
        ("extract", path, "--output", out("sound.m4a")), ("join", path, path, "--output", out("join.mp4")),
        ("decode", path, "--output", out("sound.wav")), ("frame", path, "--time", "1", "--output", out("frame.png")),
        ("convert", path, "--size", "160x90", "--output", out("small.mp4")), ("black", path), ("analyze", path),
    ):
        report = omva(component, *args)
        check(f"component: {component} reads a transport stream", "error" not in report, str(report)[:300])
    seconds = float(json.loads(media("ffprobe", "-show_format", "-of", "json", out("cut.mp4")))["format"]["duration"])
    check("component: cut keeps the time that was asked for", abs(seconds - 1) < 0.05, str(seconds))

    # What is incomplete is named by those that measure, too.
    with open(path, "rb") as f:
        d = f.read()
    short = out("short.ts")
    for packets in range(len(d) // 188 * 2 // 3, len(d) // 188):
        if d[packets * 188 - 187] & 0x5F == 1 and d[packets * 188 - 186] == 0 and d[packets * 188 - 185] & 0x20 == 0:
            break
    with open(short, "wb") as f:
        f.write(d[:packets * 188])
    missing = "PID 256 (h264): the last picture, as the file ends within it"
    for component, place, *args in (("probe", "format"), ("black", "input"), ("decode", "input", "--output", out("short.wav"))):
        report = omva(component, short, *args)
        check(f"component: {component} names what it leaves out", missing in report.get(place, {}).get("left_out", []), str(report)[:400])


def main():
    with tempfile.TemporaryDirectory() as folder:
        test_copies(folder)
        test_recordings(folder)
        test_descriptions(folder)
        test_components(folder)
    print(f"\n{len(FAILURES)} failed" if FAILURES else "\nall passed")
    return 1 if FAILURES else 0


if __name__ == "__main__":
    sys.exit(main())
