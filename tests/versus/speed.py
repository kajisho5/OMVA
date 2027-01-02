"""One or two long jobs for each component, and what they need in time and memory."""
import json
import os
import shlex
import subprocess
import sys
import time

import media
from media import ffmpeg, write
from questions import PROGRAMS

# {in} is the material and {out} the file to write. If ffmpeg needs more than one
# command, their times add up. It writes movies that can start while they load, as
# OMVA always does.
COPY = "-c copy -movflags +faststart {out}"
KEYS = "ffprobe -v error -select_streams v:0 -skip_frame nokey -show_entries frame=pts_time -of csv=p=0 {in}"
REPORT = "ffprobe -v error -show_format -show_streams -show_chapters -of json {in}"
LOUDNORM = "loudnorm=I=-20:TP=-1:LRA=50:print_format=json"
KNOWN = "linear=true:measured_I=-23:measured_TP=-9:measured_LRA=3:measured_thresh=-33"
JOBS = {
    # (what, material, arguments of OMVA, commands of ffmpeg)
    "probe": [("1 min of 1080p", "movie.mp4", "{in}", [REPORT]),
              ("5 min of MP3 without an index", "plain.mp3", "{in}", [REPORT])],
    "remux": [("1 min of 1080p", "movie.mp4", "{in} --output {out}", ["ffmpeg -i {in} -map 0 " + COPY]),
              ("1 min of 1080p from MKV", "movie.mkv", "{in} --output {out}.mp4", ["ffmpeg -i {in} -map 0 " + COPY + ".mp4"]),
              ("1 min of 1080p from a transport stream", "movie.ts", "{in} --output {out}.mp4", ["ffmpeg -i {in} -map 0 " + COPY + ".mp4"]),
              ("1 min of 1080p from FLV", "movie.flv", "{in} --output {out}.mp4", ["ffmpeg -i {in} -map 0 " + COPY + ".mp4"]),
              ("1 min of 1080p to MKV", "movie.mp4", "{in} --output {out}.mkv", ["ffmpeg -i {in} -map 0 -c copy {out}.mkv"]),
              ("1 min of 1080p to a transport stream", "movie.mp4", "{in} --output {out}.ts", ["ffmpeg -i {in} -map 0 -c copy {out}.ts"]),
              ("the pictures of 1 min of 1080p without a container", "movie.mp4", "{in} --without 1 --output {out}.h264", ["ffmpeg -i {in} -map 0:v -c copy {out}.h264"])],
    "cut": [("30 s out of 1 min of 1080p", "movie.mp4", "{in} --output {out} --start 20 --duration 30",
             ["ffmpeg -ss 20 -i {in} -t 30 -map 0 " + COPY]),
            ("8 min out of 10 min of uncompressed sound", "pcm.mov", "{in} --output {out} --start 60 --duration 480",
             ["ffmpeg -ss 60 -i {in} -t 480 -map 0 " + COPY])],
    "extract": [("the sound of 1 min of 1080p", "movie.mp4", "{in} --output {out}", ["ffmpeg -i {in} -map 0:a:0 " + COPY])],
    "join": [("three times 1 min of 1080p", "movie.mp4", "{in} {in} {in} --output {out}",
              ["ffmpeg -f concat -safe 0 -i {list} -map 0 " + COPY])],
    "decode": [("5 min of AAC", "sound.m4a", "{in} --output {out}.wav", ["ffmpeg -i {in} -c:a pcm_s16le {out}.wav"]),
               ("5 min of MP3", "sound.mp3", "{in} --output {out}.wav", ["ffmpeg -i {in} -c:a pcm_s16le {out}.wav"]),
               ("5 min of FLAC", "sound.flac", "{in} --output {out}.wav", ["ffmpeg -i {in} -c:a pcm_s24le {out}.wav"]),
               ("5 min of AC-3 in 5.1", "sound.ac3", "{in} --output {out}.wav", ["ffmpeg -i {in} {out}.wav"]),
               ("5 min of MP2", "sound.mp2", "{in} --output {out}.wav", ["ffmpeg -i {in} {out}.wav"]),
               ("5 min of ADPCM", "adpcm.wav", "{in} --output {out}.wav", ["ffmpeg -i {in} -c:a pcm_s16le {out}.wav"]),
               ("10 min of WAV as FLAC", "sound.wav", "{in} --output {out}.flac", ["ffmpeg -i {in} {out}.flac"])],
    "loudness": [("measure 10 min of WAV", "sound.wav", "{in}", ["ffmpeg -i {in} -af ebur128=peak=true:framelog=quiet -f null -"]),
                 ("make 1 min of WAV louder", "short.wav", "{in} --output {out} --target -20 --true-peak -1",
                  [f"ffmpeg -i {{in}} -af {LOUDNORM} -f null -", f"ffmpeg -i {{in}} -af {LOUDNORM}:{KNOWN} -ar 48000 {{out}}"])],
    "silence": [("10 min of WAV", "sound.wav", "{in} --threshold -60 --min-duration 0.5",
                 ["ffmpeg -i {in} -af silencedetect=n=-60dB:d=0.5 -f null -"])],
    "black": [("1 min of 1080p", "movie.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("1 min of 1080p, parts of 2 s or more", "movie.mp4", "{in}",
               ["ffmpeg -i {in} -an -vf blackdetect=d=2:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of HEVC in 1080p", "hevc.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of AV1 in 1080p", "av1.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of VP9 in 1080p", "vp9.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of VP8 in 1080p", "vp8.mkv", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of MPEG-2 in 1080p", "mpeg2.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of 1080p in 4:2:2 with 10 bits", "deep.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of interlaced 1080p", "interlaced.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of Theora in 1080p", "theora.mkv", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of Hap in 1080p", "hap.mov", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("2 s of uncompressed 1080p with 10 bits", "v210.mov", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"]),
              ("20 s of 1080p with one key frame", "one-key.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"])],
    "faults": [("1 min of 1080p", "movie.mp4", "{in}",
                ["ffmpeg -i {in} -af silencedetect=n=-60dB:d=2:mono=1,aphasemeter=video=0:phasing=1,astats -vf freezedetect=n=0.001:d=2,vfrdet -f null -"])],
    "frame": [("a picture in 1 min of 1080p", "movie.mp4", "{in} --output {out}.png --time 30.5",
               ["ffmpeg -ss 30.5 -i {in} -frames:v 1 {out}.png"]),
              ("a picture in 20 s of HEVC in 1080p", "hevc.mp4", "{in} --output {out}.png --time 10.5",
               ["ffmpeg -ss 10.5 -i {in} -frames:v 1 {out}.png"]),
              ("a picture in 20 s of AV1 in 1080p", "av1.mp4", "{in} --output {out}.png --time 10.5",
               ["ffmpeg -ss 10.5 -i {in} -frames:v 1 {out}.png"]),
              ("a picture in 20 s of VP9 in 1080p", "vp9.mp4", "{in} --output {out}.png --time 10.5",
               ["ffmpeg -ss 10.5 -i {in} -frames:v 1 {out}.png"]),
              ("a picture in 20 s of VP8 in 1080p", "vp8.mkv", "{in} --output {out}.png --time 10.5",
               ["ffmpeg -ss 10.5 -i {in} -frames:v 1 {out}.png"]),
              ("a picture in 20 s of MPEG-2 in 1080p", "mpeg2.mp4", "{in} --output {out}.png --time 10.5",
               ["ffmpeg -ss 10.5 -i {in} -frames:v 1 {out}.png"]),
              ("a picture in 20 s of interlaced 1080p", "interlaced.mp4", "{in} --output {out}.png --time 10.5",
               ["ffmpeg -ss 10.5 -i {in} -frames:v 1 {out}.png"]),
              ("a picture 10 s behind the only key frame", "one-key.mp4", "{in} --output {out}.png --time 10",
               ["ffmpeg -ss 10 -i {in} -frames:v 1 {out}.png"]),
              ("a photo of 12 megapixels as PNG", "photo.jpg", "{in} --output {out}.png", ["ffmpeg -i {in} {out}.png"]),
              ("a photo of 12 megapixels as TIFF", "photo.jpg", "{in} --output {out}.tif", ["ffmpeg -i {in} {out}.tif"]),
              ("a PNG of 12 megapixels as JPEG", "photo.png", "{in} --output {out}.jpg", ["ffmpeg -i {in} -q:v 3 {out}.jpg"])],
    "analyze": [("1 min of 1080p", "movie.mp4", "{in}",
                 [REPORT, KEYS, "ffmpeg -i {in} -vn -af silencedetect=n=-60dB:d=2,ebur128=peak=true:framelog=quiet -f null -"])],
    "convert": [("5 s of 1080p with a fade and stronger colours", "short.mp4",
                 "{in} --output {out} --filter 'fade_in length=1' --filter 'saturation factor=1.2'",
                 ["ffmpeg -i {in} -c:a copy -vf fade=in:st=0:d=1,eq=saturation=1.2 {out}"]),
                ("the sound of 1 min of 1080p through an equalizer and a compressor", "movie.mp4",
                 "{in} --output {out} --sound-filter 'highpass hz=80' --sound-filter 'compressor threshold=0.1 ratio=3'",
                 ["ffmpeg -i {in} -c:v copy -af highpass=f=80,acompressor=threshold=0.1:ratio=3 -b:a 192k {out}"]),
                ("the sound of 1 min of 1080p at another loudness", "movie.mp4", "{in} --output {out} --loudness -20 --true-peak -1",
                 [f"ffmpeg -i {{in}} -vn -af {LOUDNORM} -f null -",
                  f"ffmpeg -i {{in}} -map 0 -c:v copy -af {LOUDNORM}:{KNOWN} -ar 48000 -c:a aac -b:a 192k -movflags +faststart {{out}}"]),
                ("subtitles added to 1 min of 1080p", "movie.mp4", "{in} --output {out} --subtitles {lines}",
                 ["ffmpeg -i {in} -i {lines} -map 0 -map 1 -c copy -c:s mov_text -movflags +faststart {out}"]),
                ("5 s of 1080p as 720p", "short.mp4", "{in} --output {out} --size 1280x720",
                 ["ffmpeg -i {in} -map 0 -c copy -c:v libx264 -vf scale=1280:720:flags=lanczos -movflags +faststart {out}"]),
                ("subtitles drawn into 5 s of 1080p", "short.mp4", "{in} --output {out} --draw-subtitles {few} --font {fonts}/blocks.ttf",
                 ["ffmpeg -i {in} -map 0 -c copy -c:v libx264 -vf subtitles={few}:fontsdir={fonts}:force_style=FontName=Blocks -movflags +faststart {out}"]),
                # Both choose the colours for each picture.
                ("5 s of 1080p as a GIF of 480x270", "short.mp4", "{in} --output {out}.gif --size 480x270",
                 ["ffmpeg -i {in} -an -lavfi scale=480:270:flags=lanczos,split[a][b];[a]palettegen=stats_mode=single[p];[b][p]paletteuse=new=1 {out}.gif"]),
                ("5 s of 1080p as an animated PNG of 480x270", "short.mp4", "{in} --output {out}.apng --size 480x270",
                 ["ffmpeg -i {in} -an -vf scale=480:270:flags=lanczos {out}.apng"]),
                ("the sound of 1 min of 1080p as AC-3", "movie.mp4", "{in} --output {out} --sound-codec ac3 --sound-bit-rate 256000",
                 ["ffmpeg -i {in} -c:v copy -c:a ac3 -b:a 256k -movflags +faststart {out}"]),
                # Both are at about the same quality then.
                ("5 s of 1080p as VP8", "short.mp4", "{in} --output {out}.mkv --picture-codec vp8",
                 ["ffmpeg -i {in} -c:a copy -c:v libvpx -crf 10 -b:v 20M {out}.mkv"]),
                ("5 s of 1080p as FFV1", "short.mp4", "{in} --output {out}.mkv --picture-codec ffv1", ["ffmpeg -i {in} -c:a copy -c:v ffv1 {out}.mkv"]),
                ("5 s of 1080p as Motion JPEG", "short.mp4", "{in} --output {out} --picture-codec mjpeg",
                 ["ffmpeg -i {in} -c:a copy -c:v mjpeg -q:v 3 {out}"]),
                ("5 s of 1080p as Hap", "short.mp4", "{in} --output {out}.mov --picture-codec hap", ["ffmpeg -i {in} -c:a copy -c:v hap {out}.mov"]),
                ("5 s of 1080p as uncompressed pictures with 10 bits", "short.mp4", "{in} --output {out}.mov --picture-codec v210",
                 ["ffmpeg -i {in} -c:a copy -c:v v210 {out}.mov"])],
}
NOISE = "anoisesrc=color=pink:amplitude=0.3:sample_rate=48000:duration={},aformat=channel_layouts=stereo"
SECONDS = {"plain.mp3": 300, "pcm.mov": 600, "sound.m4a": 300, "sound.mp3": 300, "sound.flac": 300, "sound.ac3": 300, "sound.mp2": 300, "adpcm.wav": 300, "sound.wav": 600, "short.wav": 60}


def make(name, path):
    """Write the material."""
    if name == "movie.mp4":
        media.movie(path, 1800, size=(1920, 1080), painted=[(900, 959, "black")])
        return
    if name in ("movie.mkv", "movie.ts", "movie.flv"):
        media.movie(path + ".mp4", 1800, size=(1920, 1080))
        ffmpeg("-i", path + ".mp4", "-c", "copy", path)
        os.remove(path + ".mp4")
        return
    if name == "short.mp4":
        media.movie(path, 150, size=(1920, 1080))
        return
    encoders = {"hevc.mp4": [*media.X265, "-g", "30"], "av1.mp4": [*media.AV1, "-g", "60"], "vp9.mp4": [*media.VP9, "-g", "60"],
                "vp8.mkv": [*media.VP8, "-g", "60"], "mpeg2.mp4": [*media.MPEG2, "-g", "15"],
                "interlaced.mp4": [*media.INTERLACED, "-g", "30"], "deep.mp4": [*media.DEEP, "-g", "30"],
                "theora.mkv": ["-an", "-c:v", "libtheora", "-q:v", "7", "-g", "60"], "hap.mov": ["-an", "-c:v", "hap"],
                "v210.mov": ["-an", "-t", "2", "-c:v", "v210"]}
    if name in encoders:
        media.movie(path + ".mp4", 600, size=(1920, 1080))
        ffmpeg("-i", path + ".mp4", "-c", "copy", *encoders[name], path)
        os.remove(path + ".mp4")
        return
    if name in ("photo.jpg", "photo.png"):
        ffmpeg("-f", "lavfi", "-i", "gradients=size=4000x3000:seed=7:c0=0x204060:c1=0xE0B070:nb_colors=4,format=rgb24,noise=alls=8:allf=u:all_seed=3",
               "-frames:v", "1", *(["-q:v", "3", "-pix_fmt", "yuvj420p"] if name == "photo.jpg" else []), path)
        return
    if name == "one-key.mp4":
        media.movie(path, 600, size=(1920, 1080), keys=600)
        return
    noise = ["-f", "lavfi", "-i", NOISE.format(SECONDS[name])]
    kind = {"plain.mp3": ["-c:a", "libmp3lame", "-q:a", "2", "-write_xing", "0", "-id3v2_version", "0"],
            "sound.mp3": ["-c:a", "libmp3lame", "-b:a", "192k"], "sound.m4a": ["-c:a", "aac", "-b:a", "192k"], "sound.flac": ["-c:a", "flac"],
            "sound.ac3": ["-ac", "6", "-c:a", "ac3", "-b:a", "448k"], "sound.mp2": ["-c:a", "mp2", "-b:a", "256k"], "adpcm.wav": ["-c:a", "adpcm_ms"]}
    ffmpeg(*noise, *kind.get(name, ["-c:a", "pcm_s16le"]), path)


# Linux counts the memory of the program that starts another one as memory of the
# other one. So a small program starts them. What they print goes into a file.
STARTER = """
import os, sys, time
null = os.open(os.devnull, os.O_RDWR)
files = [(os.POSIX_SPAWN_DUP2, null, 0), (os.POSIX_SPAWN_OPEN, 1, sys.argv[1], os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), (os.POSIX_SPAWN_DUP2, null, 2)]
for line in sys.stdin:
    command = line.rstrip("\\n").split("\\0")
    begin = time.monotonic()
    pid = os.posix_spawnp(command[0], command, os.environ, file_actions=files)
    _, status, usage = os.wait4(pid, 0)
    print(time.monotonic() - begin, usage.ru_maxrss, os.waitstatus_to_exitcode(status), flush=True)
"""


def is_json(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        try:
            json.load(f)
        except ValueError:
            return False
    return True


class Stopwatch:
    def __init__(self, folder):
        self.printed = folder("printed.txt")
        self.starter = subprocess.Popen([sys.executable, "-I", "-S", "-c", STARTER, self.printed],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        # What a program without any memory of its own seems to need.
        self.least = self.run(["true"])[1]

    def run(self, command):
        """The seconds and the megabytes that a program needs, and whether it prints
        its result in JSON."""
        self.starter.stdin.write("\0".join(command) + "\n")
        self.starter.stdin.flush()
        seconds, kilobytes, code = self.starter.stdout.readline().split()
        if code != "0":
            raise RuntimeError(f"exit code {code}: {' '.join(command)}")
        return float(seconds), int(kilobytes) / 1024, is_json(self.printed)

    def job(self, component, folder, name, ours, theirs):
        """What OMVA and ffmpeg need for a job, as two dictionaries: the best time of
        three rounds, or of up to ten if they are short, the memory of the program
        that needs most, the number of commands, and whether all of them print JSON."""
        source = folder("long-" + name, lambda path: make(name, path))
        files = {"{in}": source, "{list}": folder("again.txt"), "{out}": folder("out" + os.path.splitext(name)[1]), "{lines}": folder("lines-20.srt"),
                 "{few}": folder("few.srt"), "{fonts}": folder("fonts")}
        write(files["{list}"], f"file '{source}'\n".encode() * 3)
        write(files["{lines}"], *(f"{i + 1}\n00:00:{3 * i:02},000 --> 00:00:{3 * i + 2:02},500\nLine {i + 1}\n\n".encode() for i in range(20)))

        os.makedirs(files["{fonts}"], exist_ok=True)
        media.font(os.path.join(files["{fonts}"], "blocks.ttf"))
        write(files["{few}"], *("1\n00:00:0{},200 --> 00:00:0{},900\n{}\n\n".format(i, i, "字字字 字字 字字字字" * (1 + i % 2)).encode() for i in range(5)))

        def filled(line):
            words = shlex.split(line)
            for mark, path in files.items():
                words = [word.replace(mark, path) for word in words]
            return words[:1] + ["-y", "-nostdin"] + words[1:] if words[0] == "ffmpeg" else words

        sides = [[[os.path.join(PROGRAMS, component), *filled(ours)]], [filled(line) for line in theirs]]
        if "{out}" in ours:
            sides[0][0].append("--overwrite")
        rounds, begin = [], time.monotonic()
        while len(rounds) < 3 or len(rounds) < 10 and time.monotonic() - begin < 2:
            rounds.append([[self.run(command) for command in side] for side in sides])
        return [{"time": min(sum(run[0] for run in each[side]) for each in rounds),
                 "memory": max(run[1] for each in rounds for run in each[side]),
                 "commands": len(sides[side]), "json": all(run[2] for run in rounds[0][side])} for side in (0, 1)]
