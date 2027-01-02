#!/usr/bin/env python3
"""What the components write has to be the same on Linux, macOS and Windows.

On one system, `make` writes the inputs with ffmpeg, runs every component on
them, and keeps the reports and the outputs. On another system, `compare` runs
the same commands on the same inputs. Every report, every output, every exit
code and every error has to be the same, byte by byte. Both also draw a text with
every font of the system that they run on, which has to succeed or to be refused.

Run: python3 tests/systems/run_tests.py make <folder> [<programs>]
     python3 tests/systems/run_tests.py compare <folder> [<programs>]
"""
import array
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

PICTURES = "testsrc2=size=320x180:rate=30:duration=6,drawbox=enable='between(t,2,3.5)':color=black:t=fill"
# 180 pictures of which no two are the same.
MOVING = "testsrc2=size=320x180:rate=30:duration=6"
# Two tones that beat against each other, and a pause.
SOUND = ("aevalsrc='0.3*sin(2*PI*440*t)+0.2*sin(2*PI*3001*t)|0.25*sin(2*PI*554.4*t)+0.1*sin(2*PI*7000*t*t/6)'"
         ":s=44100:d=6,volume=enable='between(t,2,3.5)':volume=0")
X264 = ["-c:v", "libx264", "-pix_fmt", "yuv420p", "-threads", "1", "-g", "30"]
CHAPTERS = ";FFMETADATA1\n" + "".join(
    f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={start + 2000}\ntitle={title}\n"
    for start, title in ((0, "Opening"), (2000, "第2章"), (4000, "End")))

LINES = "1\n00:00:01,000 --> 00:00:03,500\nOne\n\n2\n00:00:04,000 --> 00:00:05,000\n字幕\n"
STYLED = "WEBVTT\n\n00:00.500 --> 00:00.900 line:0\n<b>A</b> &amp; <i.x>B</i>\n\n00:00.700 --> 01:00:00.000\n<v 話者>終わり</v>\n"

SQUARES = "WEBVTT\n\n00:00.300 --> 00:00.950\n字\n\n00:00.700 --> 01:00:00.000\n<b>字</b> <i>字</i><u>字 字</u>\n"

INPUTS = {
    "av.mp4": ["-f", "lavfi", "-i", PICTURES, "-f", "lavfi", "-i", SOUND, *X264, "-bf", "2", "-c:a", "aac", "-b:a", "96k"],
    "av.mov": ["-i", "av.mp4", "-c", "copy"],
    "fragments.mp4": ["-i", "av.mp4", "-c", "copy", "-movflags", "frag_keyframe+empty_moov+delay_moov+default_base_moof"],
    "chapters.mp4": ["-i", "av.mp4", "-i", "chapters.txt", "-map", "0", "-map_chapters", "1", "-c", "copy"],
    "moving.mp4": ["-f", "lavfi", "-i", MOVING, "-f", "lavfi", "-i", SOUND, *X264, "-sc_threshold", "0", "-bf", "2",
                   "-c:a", "aac", "-b:a", "96k"],
    "moving.mov": ["-i", "moving.mp4", "-c", "copy"],
    "hevc.mp4": ["-f", "lavfi", "-i", MOVING, "-f", "lavfi", "-i", SOUND, "-c:v", "libx265", "-pix_fmt", "yuv420p",
                 "-tag:v", "hvc1", "-x265-params", "keyint=30:scenecut=0:bframes=2:log-level=error", "-c:a", "aac", "-b:a", "96k"],
    "av1.mp4": ["-f", "lavfi", "-i", MOVING, "-f", "lavfi", "-i", SOUND, "-c:v", "libsvtav1", "-pix_fmt", "yuv420p10le",
                "-preset", "8", "-g", "30", "-c:a", "aac", "-b:a", "96k"],
    "vp9.webm": ["-f", "lavfi", "-i", MOVING, "-c:v", "libvpx-vp9", "-pix_fmt", "yuv420p", "-cpu-used", "5", "-g", "30",
                 "-lag-in-frames", "20"],
    # The sound ends long before the pictures do.
    "early.mp4": ["-i", "moving.mp4", "-c:v", "copy", "-c:a", "aac", "-af", "atrim=end=2"],
    "subtitles.mp4": ["-i", "moving.mp4", "-i", "lines.srt", "-map", "0", "-map", "1", "-c", "copy", "-c:s", "mov_text"],
    "marked.mp4": ["-i", "moving.mp4", "-i", "chapters.txt", "-map", "0", "-map_chapters", "1", "-c", "copy"],
    "timecode.mov": ["-i", "moving.mp4", "-timecode", "01:00:00:00", "-c", "copy"],
    "camera.mov": ["-i", "moving.mp4", "-c:v", "prores_ks", "-c:a", "pcm_s16le", "-t", "2"],
    # Samples that are not square, and pictures that are shown turned.
    "wide.mov": ["-f", "lavfi", "-i", "testsrc2=size=360x288:rate=25:duration=3,setsar=64/45", *X264],
    "upright.mp4": ["-display_rotation", "90", "-i", "moving.mp4", "-c", "copy"],
    "large.mp4": ["-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=30000/1001:duration=1", *X264, "-preset", "medium"],
    "tiny.mp4": ["-f", "lavfi", "-i", "color=gray:size=160x90:rate=25:duration=0.2", *X264],
    "mono.m4a": ["-f", "lavfi", "-i", "anoisesrc=r=48000:c=pink:d=2:seed=5:a=0.4", "-c:a", "aac", "-b:a", "64k"],
    "constant.mp3": ["-f", "lavfi", "-i", SOUND, "-c:a", "libmp3lame", "-b:a", "128k"],
    "variable.mp3": ["-f", "lavfi", "-i", SOUND, "-c:a", "libmp3lame", "-q:a", "4"],
    "low.mp3": ["-f", "lavfi", "-i", SOUND, "-ac", "1", "-ar", "22050", "-c:a", "libmp3lame", "-b:a", "48k"],
    "s16.wav": ["-f", "lavfi", "-i", SOUND, "-c:a", "pcm_s16le"],
    "s24.wav": ["-f", "lavfi", "-i", SOUND, "-ar", "48000", "-c:a", "pcm_s24le"],
    "f32.wav": ["-f", "lavfi", "-i", SOUND, "-ar", "96000", "-c:a", "pcm_f32le"],
    "deep.flac": ["-f", "lavfi", "-i", SOUND, "-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24"],
}
# Made from others, after all of them.
REPACKED = {
    "moving.mkv": ["-i", "moving.mp4", "-i", "lines.srt", "-i", "chapters.txt", "-map", "0", "-map", "1", "-c", "copy", "-c:s", "srt"],
    "moving.ts": ["-i", "moving.mp4", "-c", "copy"],
    "open.webm": ["-f", "lavfi", "-i", "testsrc2=size=160x90:rate=30000/1001:duration=1", "-f", "lavfi", "-i", SOUND, "-t", "1",
                  "-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8", "-threads", "1", "-c:a", "libopus"],
}
# Names that the systems treat differently. The files are copies.
NAMED = {"日本語の 名前 [1].mp4": "av.mp4", "ガギグゲゴ.wav": "s16.wav"}

MOVIES = ["av.mp4", "av.mov", "fragments.mp4", "日本語の 名前 [1].mp4"]
SOUNDS = ["s16.wav", "s24.wav", "f32.wav", "ガギグゲゴ.wav"]


def commands():
    """Every command: the component and its arguments."""
    everything = [*INPUTS, *REPACKED, *NAMED, "short.mp4", "text.mp4", "missing.mp4"]
    for notation in ("json", "xml", "csv"):
        for name in everything:
            yield ["probe", "--format", notation, name]
    for name in everything:
        yield ["analyze", name]
        yield ["faults", name]
    for name in [*SOUNDS, "text.mp4"]:
        yield ["loudness", name]
        yield ["loudness", name, "--output", "out.wav", "--target", "-20", "--true-peak", "-1"]
        yield ["silence", name]
    for name in [*MOVIES, "large.mp4", "hevc.mp4", "av1.mp4", "vp9.webm", "moving.mkv", "moving.ts", "short.mp4", "s16.wav"]:
        yield ["black", name]
        yield ["frame", name, "--output", "out.png"]
        yield ["frame", name, "--time", "0.7", "--output", "out.png"]
    for name in [*MOVIES, "moving.mkv", "moving.ts", "mono.m4a", "constant.mp3", "variable.mp3", "low.mp3", "deep.flac", "short.mp4", "text.mp4"]:
        yield ["decode", name, "--output", "out.wav"]
    for name in ["moving.mp4", "moving.mov", "moving.mkv", "moving.ts", "open.webm", "hevc.mp4", "early.mp4", "subtitles.mp4", "marked.mp4", "timecode.mov"]:
        yield ["cut", name, "--start", "3.21", "--duration", "1.5", "--output", "out.mp4"]
        yield ["cut", name, "--start", "3.21", "--duration", "1.5", "--lead-in", "show", "--output", "out.mp4"]
    for name in [*MOVIES, "hevc.mp4", "early.mp4", "subtitles.mp4", "marked.mp4", "timecode.mov", "camera.mov", "large.mp4",
                 "moving.mkv", "moving.ts", "open.webm", "mono.m4a", "deep.flac", "short.mp4"]:
        yield ["remux", name, "--output", "out.mp4"]
        yield ["cut", name, "--start", "0.4", "--duration", "1.3", "--output", "out.mp4"]
        yield ["extract", name, "--output", "out.m4a"]
        yield ["join", name, name, "--output", "出力.mp4"]
        yield ["remux", name, "--output", "out.mkv"]
        yield ["join", name, name, "--no-faststart", "--output", "出力.mkv"]
    for name in [*MOVIES, "moving.mov", "moving.mkv", "moving.ts", "hevc.mp4", "early.mp4", "subtitles.mp4", "mono.m4a", "deep.flac", "large.mp4", "short.mp4", "text.mp4"]:
        yield ["convert", name, "--loudness", "-20", "--output", "out.mp4"]
        yield ["convert", name, "--gain", "-3", "--true-peak", "-6", "--sound-bit-rate", "80000", "--output", "out.mp4"]
        yield ["convert", name, "--loudness", "-9", "--true-peak", "-2", "--limiter", "30", "--output", "out.mp4"]
        yield ["convert", name, "--subtitles", "lines.srt", "--language", "jpn", "--output", "out.mp4"]
        yield ["convert", name, "--subtitles", "字幕 [1].vtt", "--gain", "-2.5", "--output", "出力.mp4"]
    for name in [*MOVIES, "moving.mov", "moving.mkv", "moving.ts", "hevc.mp4", "av1.mp4", "vp9.webm", "early.mp4", "subtitles.mp4", "wide.mov", "upright.mp4", "mono.m4a", "large.mp4",
                 "text.mp4"]:
        yield ["convert", name, "--size", "480x", "--output", "out.mp4"]
        yield ["convert", name, "--size", "x144", "--qp", "31", "--subtitles", "lines.srt", "--output", "out.mov"]
        yield ["convert", name, "--qp", "26", "--gain", "-3", "--output", "out.mp4"]
        yield ["convert", name, "--draw-subtitles", "squares.vtt", "--font", "blocks.ttf", "--output", "out.mp4"]
        yield ["convert", name, "--turn", "90", "--output", "out.mp4"]
        yield ["convert", name, "--size", "160x", "--gain", "-3", "--subtitles", "lines.srt", "--output", "out.mkv"]
        yield ["convert", name, "--crop", "64x48+8+4", "--turn", "270", "--fit", "96x96", "--upright", "--rate", "23.976", "--output", "out.mp4"]
        yield ["convert", name, "--fill", "90x160", "--mirror", "--output", "out.mov"]
    for name in ["moving.mp4", "hevc.mp4", "upright.mp4"]:
        for codec, ending in (("vp8", "mkv"), ("mjpeg", "mp4"), ("hap_q", "mov"), ("png", "mkv"), ("ffv1", "avi"), ("v210", "mov")):
            yield ["convert", name, "--picture-codec", codec, "--output", "out." + ending]
    for codec, ending in (("flac", "mp4"), ("mp2", "mkv"), ("ac3", "mp4"), ("pcm_s24be", "mov"), ("mulaw", "avi"), ("adpcm_ms", "mkv")):
        yield ["convert", "moving.mp4", "--sound-codec", codec, "--output", "out." + ending]
    yield ["remux", "open.webm", "--output", "out.webm"]
    yield ["remux", "av.mp4", "--output", "out.webm"]
    for name in ["av.mp4", "wide.mov", "upright.mp4"]:
        yield ["convert", name, "--draw-subtitles", "squares.vtt", "--font", "blocks.ttf", "--size", "x144", "--gain", "-3", "--output", "out.mov"]


    for name in [*MOVIES[:2], "mono.m4a", "variable.mp3", *SOUNDS[:2], "text.mp4", "short.mp4"]:
        yield ["share", "plan", name, "--job", "ジョブ_1", "--seconds", "1", "--notes", "lines.srt"]


def make_inputs():
    with open("chapters.txt", "w", encoding="utf-8", newline="\n") as f:
        f.write(CHAPTERS)
    with open("lines.srt", "w", encoding="utf-8", newline="\n") as f:
        f.write(LINES)
    with open("字幕 [1].vtt", "w", encoding="utf-8", newline="\n") as f:
        f.write(STYLED)
    with open("squares.vtt", "w", encoding="utf-8", newline="\n") as f:
        f.write(SQUARES)
    sys.path.insert(0, os.path.join(ROOT, "tests", "versus"))
    import media
    media.font("blocks.ttf")
    for name, arguments in {**INPUTS, **REPACKED}.items():
        subprocess.run(["ffmpeg", "-y", "-v", "error", *arguments, "-fflags", "+bitexact", name], check=True)
    os.remove("chapters.txt")
    with open("av.mp4", "rb") as f, open("short.mp4", "wb") as short:
        short.write(f.read()[:5000])
    with open("text.mp4", "wb") as f:
        f.write(b"This is no movie.\n" * 9)


def run(programs, command):
    """Run a command in an empty folder. Returns what it leaves behind."""
    program = os.path.join(programs, command[0] + (".exe" if os.name == "nt" else ""))
    names = [name for name in {*command} if os.path.exists(name)]
    environment = {key: value for key, value in os.environ.items() if key != "OMVA_USAGE_LOG"}
    outputs = {}
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as work:
        for name in names:
            shutil.copyfile(name, os.path.join(work, name))
        result = subprocess.run([program, *command[1:]], cwd=work, env=environment, capture_output=True, timeout=120)
        for path, _, files in os.walk(work):
            for name in files:
                place = os.path.relpath(os.path.join(path, name), work).replace(os.sep, "/")
                if place not in names:
                    with open(os.path.join(path, name), "rb") as f:
                        outputs[place] = f.read()
    return {"code": result.returncode, "report": result.stdout.decode("utf-8"),
            "error": result.stderr.decode("utf-8")}, outputs


def draw_with_system_fonts(programs):
    """Draw a text with every font file. Returns what went wrong."""
    folders = {"darwin": ["/System/Library/Fonts", "/Library/Fonts"], "win32": [os.path.join(os.environ.get("WINDIR", ""), "Fonts")]}
    files = [os.path.join(path, name) for folder in folders.get(sys.platform, ["/usr/share/fonts"])
             for path, _, names in os.walk(folder) for name in sorted(names) if name.lower().endswith((".ttf", ".ttc", ".otf"))]
    failures, codes, slowest = [], {}, (0, "")
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as work:
        text, output = os.path.join(work, "text.vtt"), os.path.join(work, "out.mp4")
        with open(text, "w", encoding="utf-8", newline="\n") as f:
            f.write("WEBVTT\n\n00:00.000 --> 00:01.000\nThe quick, brown fox. 0123\n")
        for font in files:
            program = os.path.join(programs, "convert" + (".exe" if os.name == "nt" else ""))
            start = time.monotonic()
            result = subprocess.run([program, "tiny.mp4", "--draw-subtitles", text, "--font", font, "--output", output, "--overwrite"],
                                    capture_output=True, encoding="utf-8", timeout=120)
            slowest = max(slowest, (time.monotonic() - start, font))
            try:
                code = json.loads(result.stderr)["error"]["code"] if result.returncode else "drawn"
            except ValueError:
                code = "no reason"
            codes.setdefault(code, []).append(os.path.basename(font))
            if code not in ("drawn", "unsupported_font", "missing_characters"):
                failures.append(f"{font}: exit code {result.returncode}: {result.stderr[:500]}")
    for code, names in codes.items():
        print(f"fonts of this system, {code}: {len(names)}, among them {', '.join(names[:8])}")
    print(f"the slowest took {slowest[0]:.2f} s: {slowest[1]}")
    return failures


def kept(folder, number, name):
    return os.path.join(folder, f"{number:03}-{name.encode('ascii', 'replace').decode().replace('?', '_').replace('/', '_')}")


def describe(ours, expected):
    """How far two WAV files with 16 bits differ, for the message."""
    if len(ours) != len(expected) or ours[:4] != b"RIFF":
        return f"{len(ours)} bytes instead of {len(expected)}"
    a, b = (array.array("h", data[44:len(data) & ~1]) for data in (ours, expected))
    steps = [abs(x - y) for x, y in zip(a, b) if x != y]
    return f"{len(steps)} of {len(a)} words differ, the largest difference is {max(steps, default=0)}"


def main():
    if len(sys.argv) not in (3, 4) or sys.argv[1] not in ("make", "compare"):
        print(__doc__)
        return 2
    folder = os.path.abspath(sys.argv[2])
    programs = os.path.abspath(sys.argv[3] if len(sys.argv) == 4 else os.path.join(ROOT, "target", "release"))
    results = os.path.join(folder, "results.json")
    outputs_folder = os.path.join(folder, "outputs")
    os.makedirs(folder, exist_ok=True)
    os.chdir(folder)
    is_reference = sys.argv[1] == "make"
    if is_reference:
        make_inputs()
        os.mkdir(outputs_folder)
        expected = []
    else:
        with open(results, encoding="utf-8") as f:
            expected = json.load(f)
    for name, original in NAMED.items():
        shutil.copyfile(original, name)

    failures, succeeded = [], 0
    for number, command in enumerate(commands()):
        found, outputs = run(programs, command)
        succeeded += found["code"] == 0
        if is_reference:
            expected.append({"command": command, "outputs": sorted(outputs), **found})
            for name, content in outputs.items():
                with open(kept(outputs_folder, number, name), "wb") as f:
                    f.write(content)
            continue
        line = " ".join(command)
        known = expected[number]
        if known["command"] != command:
            sys.exit(f"{folder} was made by another edition of this test")
        for key, value in found.items():
            if value != known[key]:
                failures.append(f"{line}: {key}\n    here:  {value!r}\n    there: {known[key]!r}")
        if sorted(outputs) != known["outputs"]:
            failures.append(f"{line}: the files {sorted(outputs)} instead of {known['outputs']}")
        for name in outputs.keys() & set(known["outputs"]):
            with open(kept(outputs_folder, number, name), "rb") as f:
                content = f.read()
            if outputs[name] != content:
                failures.append(f"{line}: {name}: {describe(outputs[name], content)}")
    failures += [f"FAIL {failure}" if is_reference else failure for failure in draw_with_system_fonts(programs)]
    for name in NAMED:
        os.remove(name)
    if is_reference:
        with open(results, "w", encoding="utf-8", newline="\n") as f:
            json.dump(expected, f, ensure_ascii=False, indent=1)
        crashed = [" ".join(e["command"]) for e in expected if e["code"] not in (0, 1)]
        print(f"{len(expected)} commands, {succeeded} of them succeed")
        print("\n".join(crashed + failures))
        return 1 if crashed or failures else 0
    for failure in failures:
        print("FAIL", failure[:1500])
    print(f"{len(expected)} commands, {len(failures)} differences")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
