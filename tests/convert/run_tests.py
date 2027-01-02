#!/usr/bin/env python3
"""ffmpeg has to play what convert wrote as the request demands.

ffmpeg makes movies, convert changes them, and ffmpeg reads the results: the
loudness, how the sound differs from the original times the gain, the packets
that must be the same as before, and the subtitles. Pictures of another size are
compared with ones that ffmpeg calculates in this size, and parts of them, turned ones
and those of another rate with what ffmpeg makes of the same movie. Subtitles are drawn with a
font that has only squares, which are counted. The last case is a whole job: two
ranges are cut out and joined, and get another volume and subtitles.

    python3 tests/convert/run_tests.py          # all cases
    python3 tests/convert/run_tests.py -k mov   # cases whose name contains "mov"

Exit status: 0 all cases passed, 1 at least one failed, 2 a tool is missing.
"""
import argparse
import array
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(ROOT, "tests", "versus"))
import media  # noqa: E402
RELEASE = os.path.join(ROOT, "target", "release")

VIDEO = "testsrc2=size={size}:rate=30000/1001:duration={length}"
# The second channel is another tone, so that swapped channels are found.
SOUND = "aevalsrc='0.1*sin(880*PI*t)*(1+0.5*sin(3*t))|0.07*sin(2*PI*1501*t)':s={rate}:d={length},aformat=channel_layouts={layout}"
# Every half second 10 ms are 14 dB louder.
BURSTS = ("aevalsrc='0.1*sin(880*PI*t)*(1+4*between(mod(t,0.5),0.2,0.21))|0.1*sin(2*PI*1501*t)*(1+4*between(mod(t,0.5),0.2,0.21))'"
          ":s={rate}:d={length},aformat=channel_layouts={layout}")
H264 = "-c:v libx264 -preset ultrafast -bf 2 -g 24 -pix_fmt yuv420p"
AAC = "-c:a aac -b:a 160k"

LINES = """1
00:00:00,250 --> 00:00:01,500
<b>The first</b> line

2
00:00:01,000 --> 00:00:02,000
Overlapping &amp; <i>slanted</i>

3
00:00:02,000 --> 00:01:00,000
字幕の最後
二行目
"""
# What is to be seen of it: the text while it does not change, without the end.
SHOWN = [(250, "The first line"), (1000, "The first line\nOverlapping &amp; slanted"), (1500, "Overlapping &amp; slanted"),
         (2000, "字幕の最後\n二行目")]


def movie(options, size="640x360", rate=48000, layout="stereo", length=4, ending="mp4", video=VIDEO, sound=SOUND):
    return size, rate, layout, length, ending, video, sound, options


# name: how ffmpeg makes the movie, and the request
CASES = {
    "louder": (movie(f"{H264} {AAC}"), "--loudness -18"),
    "quieter": (movie(f"{H264} {AAC}"), "--loudness -36"),
    "by a gain": (movie(f"{H264} {AAC}"), "--gain -4.5"),
    "with a limit for peaks": (movie(f"{H264} {AAC}"), "--loudness -20 --true-peak -3"),
    "with a limiter": (movie(f"{H264} {AAC}", sound=BURSTS), "--loudness -11 --true-peak -1 --limiter 8"),
    "with a bit rate": (movie(f"{H264} {AAC}"), "--gain 0 --sound-bit-rate 96000"),
    "one channel at 44.1 kHz": (movie(f"{H264} -c:a aac -b:a 64k", rate=44100, layout="mono"), "--loudness -23"),
    "32 kHz": (movie(f"{H264} {AAC}", rate=32000), "--loudness -23"),
    "mov": (movie(f"{H264} {AAC}", ending="mov"), "--loudness -23 --subtitles {lines} --language jpn"),
    "mov at 44.1 kHz": (movie(f"{H264} {AAC}", ending="mov", rate=44100, layout="mono"), "--loudness -23"),
    "subtitles": (movie(f"{H264} {AAC}"), "--subtitles {lines} --language jpn"),
    "subtitles without sound": (movie(f"{H264} -an"), "--subtitles {lines}"),
    "fragments": (movie(f"{H264} {AAC} -movflags frag_keyframe+empty_moov+delay_moov"), "--loudness -23 --subtitles {lines}"),
    "hevc": (movie(f"-c:v libx265 -preset ultrafast -x265-params log-level=error -tag:v hvc1 {AAC}"), "--loudness -23 --subtitles {lines}"),
    "sound alone": (movie(f"-vn {AAC}", ending="m4a"), "--loudness -23"),
    # The sound begins later than the picture, and ends before it.
    "late sound": (movie(f"{H264} {AAC} -af atrim=0.5:2.7"), "--loudness -23 --subtitles {lines}"),
}
# Pictures that a formula defines in every size. The colour samples lie where H.264
# has them if nothing else is stated: at the left, and halfway between two rows.
WAVES = ("nullsrc=size={size}:rate={rate}:duration={length},format=yuv420p,"
         "geq=lum='128+70*sin(2*PI*(3*(X+0.5)/W+T/3))*cos(4*PI*(Y+0.5)/H)'"
         ":cb='128+50*sin(2*PI*(2*(X+0.25)/W+T/2))':cr='128+50*cos(2*PI*(2*(Y+0.5)/H+T/4))'")


def pictures(request, stored, size="640x360", ending="mp4", change="", options="", header=None, rate="30000/1001"):
    return request, stored, size, ending, change, options, header, rate


# name: the request, the stored size that must result, and how the input differs from
# the others: its size, further filters and options, and what its header states
PICTURES = {
    "smaller pictures": pictures("--size 426x240", "426x240"),
    "larger pictures": pictures("--size x720", "1280x720"),
    "only another quality": pictures("--qp 12", "640x360"),
    "samples that are not square": pictures("--size 640x480", "640x480", size="720x480", change=",setsar=8/9"),
    "a header that repeats the stored size": pictures("--size 1024x", "1024x576", size="720x576", ending="mov", change=",setsar=64/45"),
    "a turned picture": pictures("--size 180x320", "320x180", header="90"),
    # Every seventh picture is missing, and there is a gap.
    "pictures that do not all last equally long": pictures(
        "--size 320x", "320x180", change=",select='not(eq(mod(n,7),3))',setpts='PTS+gt(N,40)*0.35/TB'", options="-fps_mode vfr"),
    "pictures in fragments": pictures("--size 320x", "320x180", options="-movflags frag_keyframe+empty_moov+delay_moov"),
    "59.94 pictures in a second": pictures("--size 480x270", "480x270", rate="60000/1001"),
    "size, volume and subtitles": pictures("--size 320x --loudness -23 --subtitles {lines}", "320x180"),
}
# name: the request, the size in which the pictures must be shown, the filters with which
# ffmpeg gets the same pictures, what has to become of them, and how the input differs
RESHAPED = {
    "a part": ("--crop 300x200+64+32", (300, 200), "crop=300:200:64:32", "encoded", {}),
    "a part of a turned picture": ("--crop 300x200+20+32", (300, 200), "crop=300:200:20:32", "encoded", {"header": "90"}),
    "turned by the file": ("--turn 90", (360, 640), "transpose=clock", "turned", {}),
    "turned twice": ("--turn 270 --mirror", (640, 360), "transpose=cclock,hflip", "turned", {"header": "90"}),
    "hevc turned by the file": ("--turn 90", (360, 640), "transpose=clock", "turned", {"codec": "libx265 -x265-params log-level=error -tag:v hvc1"}),
    "turned samples": ("--turn 270 --upright", (360, 640), "transpose=cclock", "encoded", {}),
    "a turned picture that becomes upright": ("--upright", (360, 640), "null", "encoded", {"header": "-90"}),
    "black beside the picture": (
        "--fit 400x400", (400, 400), "scale=400:226:flags=bicubic,pad=400:400:0:86", "encoded", {}),
    "a filled frame": ("--fill 360x360 --turn 180", (360, 360), "crop=360:360,hflip,vflip", "encoded", {}),
    "fewer pictures": ("--rate 12.5", (640, 360), "{early}fps=25/2:round=up:start_time=0", "encoded", {}),
    "more pictures": ("--rate 59.94", (640, 360), "{early}fps=60000/1001:round=up:start_time=0", "encoded", {"rate": "25"}),
    "other pictures in every respect": (
        "--crop 320x320+0+20 --turn 90 --fit 300x200 --upright --rate 24", (300, 200),
        "crop=320:320:0:20,transpose=clock,scale=200:200:flags=bicubic,pad=300:200:50:0,{early}fps=24:round=up:start_time=0", "encoded", {}),
}
DARK = WAVES.replace("128+70", "90+50")  # nothing in it is nearly white
# name: the request, the stored size and the size in which the pictures are shown
DRAWN = {
    "drawn subtitles": ("--draw-subtitles {squares} --font {font}", (640, 360), (640, 360)),
    "drawn and smaller, with volume and a track": (
        "--draw-subtitles {squares} --font {font} --size 480x --loudness -23 --subtitles {lines}", (480, 270), (480, 270)),
    "drawn on samples that are not square": ("--draw-subtitles {squares} --font {font}", (720, 480), (640, 480)),
}
# When how many squares are in the line that has most of them. Two of these times lie
# between two pictures, and the last one behind the end of the movie.
SQUARES = [(0, 0), (0.51, 2), (1.0, 5), (1.77, 5), (2.2, 0), (3.0, 1), (9, 1)]
# name: the codec and the ending of the output, what ffprobe calls the codec and the format
# of the samples, and how the pictures must be: in which format they are the same as
# before, or how near they are (PSNR of R, G and B in dB)
CODED = {
    f"pictures in {codec}.{ending}": (codec, ending, called, form, demanded)
    for codec, endings, called, form, demanded in [
        ("vp8", "mkv webm ivf avi", "vp8", "yuv420p", 37), ("h264", "mkv", "h264", "yuv420p", 40),
        ("ffv1", "mov mkv avi", "ffv1", "yuv420p", "yuv420p"), ("mjpeg", "mov mp4 mkv", "mjpeg", "yuvj420p", 38),
        ("png", "mov mkv avi", "png", "rgb24", 40), ("hap", "mov mkv avi", "hap", "rgb0", 32),
        ("hap_alpha", "mov", "hap", "rgba", 32), ("hap_q", "mov", "hap", "rgb0", 35),
        ("rawvideo", "mov mkv", "rawvideo", "uyvy422", 38), ("v210", "mov mkv avi", "v210", "yuv422p10le", 38),
        ("v308", "mov mkv", "rawvideo", "vyu444", 40), ("v408", "mov", "rawvideo", "uyva", 40),
        ("v410", "mov mkv", "rawvideo", "v30xle", 40), ("r210", "mov avi", "r210", "gbrp10le", 40),
        ("r10k", "mov mkv", "r10k", "gbrp10le", 40)]
    for ending in endings.split()
}
# The codecs whose samples have to be the same as before, and the noise of the others in dB.
SOUNDS = {
    f"sound in {codec}.{ending}": (codec, ending, noise)
    for codec, endings, noise in [
        ("aac", "mov mkv", 40), ("flac", "mp4 mkv", None), ("mp2", "mov mkv", 50), ("ac3", "mp4 mkv", 50),
        ("pcm_u8", "mov mkv", 35), ("pcm_s16le", "mov avi", 80), ("pcm_s16be", "mov mp4", 80), ("pcm_s24le", "mkv avi mp4", None),
        ("pcm_s24be", "mov", None), ("pcm_s32le", "mov avi", None), ("pcm_s32be", "mov", None), ("pcm_f32le", "mp4 mkv avi", None),
        ("pcm_f32be", "mov", None), ("pcm_f64le", "mkv mov", None), ("pcm_f64be", "mov", None), ("alaw", "mov mkv avi", 30),
        ("mulaw", "mov mkv avi", 30), ("adpcm_ima_qt", "mov", 30), ("adpcm_ima_wav", "mov mkv avi", 30), ("adpcm_ms", "mov mkv avi", 35),
        ("adpcm_yamaha", "mkv avi", 30)]
    for ending in endings.split()
}
CUES = [(0.51, 1.77, "字字"), (1.0, 2.2, "字字字 字字"), (3.0, 9, "<i>字</i>")]
WHOLE_JOB = "the whole job"
FIELDS = "interlaced pictures in ffv1.mkv"


def run(*command):
    return subprocess.run(command, capture_output=True, timeout=300)


def omva(component, *arguments):
    result = run(os.path.join(RELEASE, component), *arguments)
    if result.returncode:
        raise AssertionError(f"{component}: {result.stderr.decode()[-500:]}")
    return json.loads(result.stdout)


def ffmpeg(*arguments):
    result = run("ffmpeg", "-v", "error", "-nostdin", *arguments)
    if result.returncode or result.stderr:
        raise AssertionError(f"ffmpeg {' '.join(arguments)}: {result.stderr.decode()[-500:]}")
    return result.stdout


def streams(path):
    result = run("ffprobe", "-v", "error", "-show_streams", "-of", "json", path)
    if result.returncode or result.stderr:
        raise AssertionError(f"ffprobe: {result.stderr.decode()[-500:]}")
    return json.loads(result.stdout)["streams"]


def packets(path, kind):
    """The times, sizes and digests of the packets of the first stream of a kind."""
    fields = "packet=pts_time,dts_time,size,flags,data_hash"
    return run("ffprobe", "-v", "error", "-select_streams", f"{kind}:0", "-show_entries", fields, "-show_data_hash", "md5",
               "-of", "csv=p=0", path).stdout


def loudness(path):
    log = run("ffmpeg", "-nostdin", "-nostats", "-i", path, "-map", "0:a:0", "-af", "ebur128=peak=true", "-f", "null", "-").stderr.decode()
    summary = log[log.rindex("Summary:"):]
    return float(re.search(r"I:\s+(\S+) LUFS", summary)[1]), float(re.search(r"Peak:\s+(\S+) dBFS", summary)[1])


def samples(path):
    return array.array("f", ffmpeg("-i", path, "-map", "0:a:0", "-f", "f32le", "-"))


def shown(path):
    """The subtitles as ffmpeg reads them: when each begins, and its text."""
    text = ffmpeg("-i", path, "-map", "0:s:0", "-f", "srt", "-").decode()
    lines = []
    for block in text.strip().split("\n\n"):
        _, times, *rest = block.split("\n")
        hours, minutes, seconds = times.split(" --> ")[0].replace(",", ".").split(":")
        start = round((int(hours) * 3600 + int(minutes) * 60 + float(seconds)) * 1000)
        lines.append((start, re.sub(r"</?(font|b|i|u)\b[^>]*>", "", "\n".join(rest))))
    return lines


def demand(is_right, message):
    if not is_right:
        raise AssertionError(message)


def check_subtitles(path, language, size):
    stream = next(stream for stream in streams(path) if stream["codec_type"] == "subtitle")
    demand(stream["codec_name"] == "mov_text", f"the subtitles are {stream['codec_name']}")
    demand(stream.get("tags", {}).get("language", "und") == language, f"the language is {stream.get('tags')}")
    demand(stream["disposition"]["default"] == 1, "the subtitles are not shown by default")
    width, height = map(int, size.split("x"))
    demand((stream["width"], stream["height"]) == (width, round(height * 0.15)), "the subtitles have another area")
    demand(shown(path) == SHOWN, f"the subtitles are {shown(path)}")


def check(work, name):
    path = os.path.join(work, name.replace(" ", "-"))
    lines = path + ".srt"
    with open(lines, "w", encoding="utf-8", newline="\n") as f:
        f.write(LINES)
    if name == WHOLE_JOB:
        return check_whole_job(path, lines)
    if name in PICTURES:
        return check_pictures(work, name, lines)
    if name in RESHAPED:
        return check_reshaped(work, name)
    if name in DRAWN:
        return check_drawn(path, name, lines)
    if name == FIELDS:
        return check_fields(path)
    if name in CODED:
        return check_coded(path, name)
    if name in SOUNDS:
        return check_sound_codec(path, name)

    (size, rate, layout, length, ending, video, sound, options), request = CASES[name]
    source, output = f"{path}.{ending}", f"{path}-converted.{ending}"
    ffmpeg("-f", "lavfi", "-i", video.format(size=size, length=length), "-f", "lavfi", "-i",
           sound.format(rate=rate, layout=layout, length=length), *options.split(), source)
    request = request.format(lines=lines).split()
    report = omva("convert", source, "--output", output, *request)
    demand(report["verified"] is True, "it is not verified")
    before, after = streams(source), streams(output)
    kinds = [stream["codec_type"] for stream in before]
    demand([stream["codec_type"] for stream in after] == kinds + ["subtitle"] * ("--subtitles" in request), "other tracks")

    if "video" in kinds:
        demand(packets(source, "v") == packets(output, "v"), "the pictures are not the same")
    if "--subtitles" in request:
        check_subtitles(output, request[request.index("--language") + 1] if "--language" in request else "und", size)
    if "audio" not in kinds:
        return
    if "sound" not in report:
        demand(packets(source, "a") == packets(output, "a"), "the sound is not the same")
        return

    old, new = (next(stream for stream in all if stream["codec_type"] == "audio") for all in (before, after))
    for key in ("codec_name", "profile", "sample_rate", "channels", "start_time"):
        demand(old[key] == new[key], f"{key} is {new[key]} instead of {old[key]}")
    level, peak = loudness(output)
    gain = report["sound"]["gain_db"]
    target = float(request[1]) if request[0] == "--loudness" else loudness(source)[0] + gain
    # ffmpeg states one digit, and the volume may be off by 0.1 dB.
    demand(abs(level - target) <= 0.2, f"ffmpeg measures {level} LUFS instead of {target}")
    if "--true-peak" in request:
        demand(peak <= float(request[request.index("--true-peak") + 1]) + 0.1, f"ffmpeg measures a peak of {peak} dBTP")

    old, new = samples(source), samples(output)
    factor = 10 ** (gain / 20)
    if "--limiter" in request:
        # The rest of the sound only gets the gain. The limiter reaches 3 ms from a peak.
        demand(report["sound"]["limiter_db"] > 3, "nothing was limited")
        near = [0.195 < i // 2 / rate % 0.5 < 0.215 for i in range(len(old))]
        old, new = ([0 if skip else value for value, skip in zip(values, near)] for values in (old, new))
    # The last frame of the original can play some samples behind its end.
    channels = 1 if layout == "mono" else 2
    demand(0 <= len(old) - len(new) <= 1024 * channels or len(new) - len(old) <= channels, f"{len(new)} samples instead of {len(old)}")
    difference = sum((a * factor - b) ** 2 for a, b in zip(old, new))
    energy = sum(b * b for b in new)
    demand(difference < energy / 300, f"the sound differs by {difference / energy:.4f} of its energy")


def times(path):
    """When ffmpeg shows the pictures, and which of them are key frames."""
    fields = "frame=pts_time,key_frame"
    found = run("ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", fields, "-of", "json", path)
    demand(found.returncode == 0 and not found.stderr, f"ffprobe: {found.stderr.decode()[-500:]}")
    return [(float(frame["pts_time"]), frame["key_frame"] == 1) for frame in json.loads(found.stdout)["frames"]]


def check_pictures(work, name, lines):
    request, stored, size, ending, change, options, header, rate = PICTURES[name]
    path = os.path.join(work, name.replace(" ", "-"))
    before, after = f"{path}.{ending}", f"{path}-new.{ending}"
    waves = WAVES.format(size=size, rate=rate, length=5) + change
    sound = SOUND.format(rate=48000, length=5, layout="stereo")
    encode = f"-c:v libx264 -preset fast -crf 6 -bf 2 -g 50 {AAC} {options}".split()
    ffmpeg("-f", "lavfi", "-i", waves, "-f", "lavfi", "-i", sound, *encode, before)
    if header:
        os.rename(before, f"{path}-flat.{ending}")
        ffmpeg("-display_rotation", header, "-i", f"{path}-flat.{ending}", "-c", "copy", before)
    arguments = [word.format(lines=lines) for word in request.split()]
    report = omva("convert", before, "--output", after, *arguments, *([] if "--qp" in request else ["--qp", "12"]))
    demand(report["verified"] is True and report["pictures"]["action"] == "encoded", "it is not verified or not encoded")

    old, new = [streams(file)[0] for file in (before, after)]
    demand(f"{new['width']}x{new['height']}" == stored, f"the size is {new['width']}x{new['height']}")
    if "--size" in request:
        demand(new.get("sample_aspect_ratio") == "1:1", f"the samples are {new.get('sample_aspect_ratio')}")
    turned = [[side.get("rotation") for side in stream.get("side_data_list", []) if "rotation" in side] for stream in (old, new)]
    demand(turned[0] == turned[1] and bool(turned[0]) == bool(header), f"the pictures were turned by {turned[0]}, now by {turned[1]}")

    old, new = times(before), times(after)
    demand(len(old) == len(new) == report["pictures"]["pictures"], f"{len(old)} pictures became {len(new)}")
    off = max(abs(a[0] - b[0]) for a, b in zip(old, new))
    demand(off <= 0.0011, f"a picture is shown {off} s too early or too late")
    keys = [at for at, is_key in new if is_key] + [new[-1][0]]
    demand(new[0][1] and max(b - a for a, b in zip(keys, keys[1:])) < 2.4, f"key frames at {keys[:-1]}")
    if "--loudness" in request:
        demand(abs(loudness(after)[0] + 23) <= 0.2, "the volume is another one")
        check_subtitles(after, "und", stored)
    else:
        # In a fragmented file, ffprobe does not mark the sound in front of the recording.
        old, now = [packets(file, "a").replace(b"KD_", b"K__") for file in (before, after)]
        demand(old == now, "the sound is not the same")

    # Both sides are numbered, so that only the pictures themselves are compared.
    waves = WAVES.format(size=stored, rate=rate, length=5) + change.split(",setsar")[0]
    number = "settb=1/25,setpts=N"
    graph = f"[0:v]{number}[a];[1:v]{number}[b];[a][b]psnr=stats_file=-"
    found = ffmpeg("-noautorotate", "-i", after, "-f", "lavfi", "-i", waves, "-lavfi", graph, "-f", "null", "-").decode()
    values = [[float(value) for value in re.findall(r"psnr_[yuv]:([0-9.]+)", line.replace("inf", "99"))] for line in found.splitlines()]
    demand(len(values) == len(new), f"{len(values)} pictures were compared")
    worst = [min(plane) for plane in zip(*values)]
    demand(min(worst) >= 42, f"the planes differ from the calculated pictures: PSNR {worst} dB")


def check_reshaped(work, name):
    """ffmpeg does the same with the same movie. Both results are compared as they are shown."""
    request, size, filters, action, given = RESHAPED[name]
    path = os.path.join(work, name.replace(" ", "-"))
    before, flat, after = f"{path}.mp4", f"{path}-flat.mp4", f"{path}-new.mp4"
    waves = WAVES.format(size="640x360", rate=given.get("rate", "30000/1001"), length=4)
    sound = SOUND.format(rate=48000, length=4, layout="stereo")
    ffmpeg("-f", "lavfi", "-i", waves, "-f", "lavfi", "-i", sound,
           *f"-c:v {given.get('codec', 'libx264')} -preset fast -crf 6 -bf 2 {AAC}".split(), flat)
    header = given.get("header")
    ffmpeg(*(["-display_rotation", header] if header else []), "-i", flat, "-c", "copy", before)
    report = omva("convert", before, "--output", after, *request.split(), *([] if action == "turned" else ["--qp", "12"]))
    demand(report["verified"] is True and report["pictures"]["action"] == action, f"the pictures are {report['pictures']['action']}")
    demand(packets(before, "a") == packets(after, "a"), "the sound is not the same")
    if action == "turned":
        demand(packets(before, "v") == packets(after, "v"), "the pictures are not the same")
    if "--upright" in request:
        demand(not any("rotation" in side for side in streams(after)[0].get("side_data_list", [])), "the file turns the pictures")
    old, new = streams(before)[0], streams(after)[0]
    demand(abs(float(old["duration"]) - float(new["duration"])) < 0.001, f"{old['duration']} s became {new['duration']} s")

    number = "settb=AVTB,setpts=N/TB"
    # A picture that begins within the next millisecond is meant as well.
    filters = filters.format(early="settb=AVTB,setpts=PTS-0.001/TB,")
    graph = f"[0:v]{number}[a];[1:v]{filters},setsar=1,{number}[b];[a][b]psnr=stats_file=-"
    found = ffmpeg("-i", after, "-i", before, "-lavfi", graph, "-f", "null", "-").decode()
    values = [[float(value) for value in re.findall(r"psnr_[yuv]:([0-9.]+)", line.replace("inf", "99"))] for line in found.splitlines()]
    shown = len(times(after))
    demand(abs(len(values) - shown) <= 1, f"{shown} pictures, but ffmpeg makes another number: {len(values)} were compared")
    worst = [min(plane) for plane in zip(*values[:shown])]
    demand(min(worst) >= 38, f"the planes differ from ffmpeg's pictures: PSNR {worst} dB")
    size_shown = ffmpeg("-i", after, "-frames:v", "1", "-f", "image2pipe", "-c:v", "pgm", "-").split(maxsplit=3)[1:3]
    demand(tuple(map(int, size_shown)) == size, f"the pictures are shown with {size_shown}")


def check_drawn(path, name, lines):
    request, stored, shown = DRAWN[name]
    before, after, font, cues = path + ".mp4", path + "-new.mp4", path + ".ttf", path + ".vtt"
    size = {(480, 270): (640, 360)}.get(stored, stored)
    waves = DARK.format(size=f"{size[0]}x{size[1]}", rate="30000/1001", length=4)
    shape = f",setsar={shown[0] * stored[1]}/{shown[1] * stored[0]}"
    ffmpeg("-f", "lavfi", "-i", waves + shape, "-f", "lavfi", "-i", SOUND.format(rate=48000, length=4, layout="stereo"),
           *f"-c:v libx264 -preset fast -crf 6 -bf 2 -g 50 {AAC}".split(), before)
    media.font(font)
    media.write(cues, b"WEBVTT\n\n", *(f"00:{start:06.3f} --> 00:{end:06.3f}\n{text}\n\n".encode() for start, end, text in CUES))
    arguments = [word.format(lines=lines, squares=cues, font=font) for word in request.split()]
    report = omva("convert", before, "--output", after, "--qp", "12", *arguments)
    drawn = report["drawn_subtitles"]
    demand(report["verified"] is True and (drawn["cues"], drawn["shortened"], drawn["font"]) == (3, 1, "Blocks"), f"the report says {drawn}")

    new = streams(after)[0]
    demand((new["width"], new["height"]) == stored, f"the size is {new['width']}x{new['height']}")
    old, new, squares = times(before), times(after), media.squares(after, shown)
    demand(len(old) == len(new) == len(squares), f"{len(old)} pictures became {len(new)}")
    for (at, _), (count, width, height) in zip(new, squares):
        expected = {count for (start, count), (end, _) in zip(SQUARES, SQUARES[1:]) if start - 0.018 < at + 1e-6 < end + 0.018}
        demand(count in expected, f"{count} squares at {at} s instead of {expected}")
        # A slanted one is wider at no height.
        demand(not count or abs(width - 0.044 * shown[1]) <= 2.5 and abs(height - 0.044 * shown[1]) <= 2.5, f"a square has {width}x{height} at {at} s")
    changes = sum(a[0] != b[0] for a, b in zip(squares, squares[1:]))
    demand(changes == 4, f"the text changes {changes} times")

    # The upper half is as before.
    waves = DARK.format(size=f"{stored[0]}x{stored[1]}", rate="30000/1001", length=4)
    number = "settb=1/25,setpts=N,crop=iw:ih/2:0:0"
    found = ffmpeg("-i", after, "-f", "lavfi", "-i", waves, "-lavfi", f"[0:v]{number}[a];[1:v]{number}[b];[a][b]psnr=stats_file=-", "-f", "null", "-")
    worst = min(float(value) for value in re.findall(rb"psnr_[yuv]:([0-9.]+)", found.replace(b"inf", b"99")))
    demand(worst >= 42, f"the upper half differs from the calculated pictures: PSNR {worst} dB")


def check_coded(path, name):
    """ffmpeg decodes each codec from each container, and gets the pictures of the source at their times."""
    codec, ending, called, form, demanded = CODED[name]
    before, after = path + ".mp4", f"{path}-new.{ending}"
    about = ",setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709:range=tv"
    ffmpeg("-f", "lavfi", "-i", WAVES.format(size="160x90", rate=30, length=1) + about, *"-c:v libx264 -crf 4 -bf 2".split(), before)
    # The pictures of an H.264 movie are copied if it is not told how fine it has to be.
    report = omva("convert", before, "--output", after, "--picture-codec", codec, *{"h264": ["--qp", "10"], "vp8": ["--qp", "2"]}.get(codec, []))
    stated = report["pictures"]
    demand(report["verified"] is True and stated["action"] == "encoded", "it is not verified or not encoded")
    demand(stated["lossless"] is isinstance(demanded, str), f"lossless is {stated['lossless']}")
    if called in ("vp8", "mjpeg", "h264", "hap"):
        demand(20 < stated["lowest_psnr_db"] <= stated["psnr_db"], f"{stated['lowest_psnr_db']} of {stated['psnr_db']} dB")
    new = streams(after)[0]
    demand((new["codec_name"], new["pix_fmt"]) == (called, form), f"ffprobe calls it {new['codec_name']} {new['pix_fmt']}")
    demand((new["width"], new["height"]) == (160, 90), "the size is another one")
    numbers = [json.loads(run("ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time,dts_time", "-of", "json",
                              file).stdout)["packets"] for file in (before, after)]
    # AVI has only times for decoding, which are those of showing for all codecs here.
    old, now = (sorted(float(packet.get("pts_time") or packet["dts_time"]) for packet in packets) for packets in numbers)
    demand(len(old) == len(now) == 30 and max(abs(a - b) for a, b in zip(old, now)) <= 0.0011, f"the pictures are shown at {now}")
    if isinstance(demanded, str):
        raw = [ffmpeg("-i", file, "-pix_fmt", demanded, "-f", "rawvideo", "-") for file in (before, after)]
        demand(raw[0] == raw[1], "the pictures are not the same")
        return
    # AVI does not say which colours they are, and ffmpeg takes others for small pictures then.
    given = "in_color_matrix=bt709:" if ending == "avi" and form.startswith("yuv4") and codec != "vp8" else ""
    number = "settb=1/30,setpts=N,scale={}out_range=pc:sws_flags=accurate_rnd+full_chroma_int+full_chroma_inp+bicubic,format=gbrp"
    graph = f"[0:v]{number.format(given)}[a];[1:v]{number.format('')}[b];[a][b]psnr=stats_file=-"
    found = ffmpeg("-i", after, "-i", before, "-lavfi", graph, "-f", "null", "-").decode()
    values = [float(value) for value in re.findall(r"psnr_[rgb]:([0-9.]+)", found.replace("inf", "99"))]
    demand(len(values) == 90 and min(values) >= demanded, f"{len(values) // 3} pictures were compared, the worst plane has {min(values)} dB")


def check_fields(path):
    """Two halves of a picture from different times are not written as one."""
    before, after = path + ".mp4", path + "-new.mkv"
    ffmpeg("-f", "lavfi", "-i", WAVES.format(size="160x96", rate=25, length=1) + ",setfield=tff", *"-c:v libx264 -x264-params tff=1 -flags +ilme+ildct".split(), before)
    found = run(os.path.join(RELEASE, "convert"), before, "--output", after, "--picture-codec", "ffv1")
    demand(found.returncode == 1 and json.loads(found.stderr)["error"]["code"] == "interlaced_not_supported", found.stderr.decode()[-300:])
    demand(not os.path.exists(after), "there is an output")


def check_sound_codec(path, name):
    """ffmpeg plays the samples of the source, no more and no less, and at their places."""
    codec, ending, noise = SOUNDS[name]
    before, after = path + ".mov", f"{path}-new.{ending}"
    tones = "aevalsrc='0.4*sin(880*PI*t)+0.05*sin(6222*PI*t)|0.4*sin(1320*PI*t)':s=48000:d=1.003"
    ffmpeg("-f", "lavfi", "-i", tones, "-c:a", "pcm_s24le" if codec == "pcm_s24be" else "pcm_s24be", before)
    report = omva("convert", before, "--output", after, "--sound-codec", codec)
    stated = report["sound"]
    demand(report["verified"] is True and stated["action"] == "encoded" and stated["clipped_samples"] in (0, None), "not verified, or clipped")
    demand(stated["lossless"] is (noise is None), f"lossless is {stated['lossless']}")
    # ffprobe gives both layers the same name in MP4 and MOV.
    called = {"alaw": "pcm_alaw", "mulaw": "pcm_mulaw", "mp2": "mp3" if ending == "mov" else "mp2"}.get(codec, codec)
    found = streams(after)[0]
    demand((found["codec_name"], found["sample_rate"], found["channels"]) == (called, "48000", 2), f"it is {found['codec_name']}")
    old, new = (array.array("d", ffmpeg("-threads", "1", "-i", file, "-f", "f64le", "-")) for file in (before, after))
    # ffmpeg also plays what fills the last block up.
    filling = 2 * 2048 if codec.startswith("adpcm") else 0
    demand(0 <= len(new) - len(old) <= filling, f"{len(new) // 2} samples instead of {len(old) // 2}")
    off = sum((a - b) ** 2 for a, b in zip(old, new))
    energy = sum(a * a for a in old)
    demand(off == 0 if noise is None else off < energy / 10 ** (noise / 10), f"the noise has {off / energy:.2e} of the energy")


def check_whole_job(path, lines):
    """Cut, join, set the volume, add subtitles, all without ffmpeg."""
    source = path + ".mp4"
    ffmpeg("-f", "lavfi", "-i", VIDEO.format(size="640x360", length=6), "-f", "lavfi", "-i",
           SOUND.format(rate=48000, layout="stereo", length=6), *f"{H264} {AAC}".split(), source)
    parts = [(1.2, 1.5), (3.7, 1.7)]
    names = [f"{path}-part-{i}.mp4" for i in range(len(parts))]
    for (start, length), name in zip(parts, names):
        omva("cut", source, "--output", name, "--start", str(start), "--duration", str(length))
    joined, output = path + "-joined.mp4", path + "-done.mp4"
    omva("join", *names, "--output", joined)
    report = omva("convert", joined, "--output", output, "--loudness", "-16", "--true-peak", "-1", "--subtitles", lines)
    demand(report["verified"] is True, "it is not verified")
    demand([stream["codec_type"] for stream in streams(output)] == ["video", "audio", "subtitle"], "other tracks")
    demand(packets(joined, "v") == packets(output, "v"), "the pictures are not the same")
    level, peak = loudness(output)
    demand(abs(level + 16) <= 0.2 and peak <= -0.9, f"ffmpeg measures {level} LUFS and a peak of {peak} dBTP")
    check_subtitles(output, "und", "640x360")
    # A cut shows its last picture to the end.
    length, picture = sum(length for _, length in parts), 1001 / 30000
    for actual in (report["input"]["duration"], len(samples(output)) / 2 / 48000):
        demand(-0.03 < actual - length < len(parts) * picture + 0.03, f"{actual} s instead of {length}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("-k", default="", help="only cases whose name contains this")
    chosen = [name for name in [*CASES, *PICTURES, *RESHAPED, *DRAWN, *CODED, FIELDS, *SOUNDS, WHOLE_JOB] if parser.parse_args().k in name]
    for tool in ("cargo", "ffmpeg", "ffprobe"):
        if not shutil.which(tool):
            print(f"{tool} is missing")
            return 2
    built = run("cargo", "build", "--release", "--quiet", "--manifest-path", os.path.join(ROOT, "Cargo.toml"))
    if built.returncode:
        print(built.stderr.decode())
        return 2

    failed = 0
    with tempfile.TemporaryDirectory() as work, concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
        for name, case in [(name, pool.submit(check, work, name)) for name in chosen]:
            try:
                case.result()
                print(f"ok   {name}", flush=True)
            except AssertionError as problem:
                print(f"FAIL {name}: {problem}", flush=True)
                failed += 1
    print(f"{len(chosen) - failed} of {len(chosen)} cases passed")
    return 1 if failed or not chosen else 0


if __name__ == "__main__":
    sys.exit(main())
