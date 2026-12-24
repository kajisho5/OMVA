"""One or two long jobs for each component, and what they need in time and memory."""
import os
import subprocess
import sys

import media
from media import ffmpeg, write
from questions import PROGRAMS

ROUNDS = 3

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
    "remux": [("1 min of 1080p", "movie.mp4", "{in} --output {out}", ["ffmpeg -i {in} -map 0 " + COPY])],
    "cut": [("30 s out of 1 min of 1080p", "movie.mp4", "{in} --output {out} --start 20 --duration 30",
             ["ffmpeg -ss 20 -i {in} -t 30 -map 0 " + COPY]),
            ("8 min out of 10 min of uncompressed sound", "pcm.mov", "{in} --output {out} --start 60 --duration 480",
             ["ffmpeg -ss 60 -i {in} -t 480 -map 0 " + COPY])],
    "extract": [("the sound of 1 min of 1080p", "movie.mp4", "{in} --output {out}", ["ffmpeg -i {in} -map 0:a:0 " + COPY])],
    "join": [("three times 1 min of 1080p", "movie.mp4", "{in} {in} {in} --output {out}",
              ["ffmpeg -f concat -safe 0 -i {list} -map 0 " + COPY])],
    "decode": [("5 min of AAC", "sound.m4a", "{in} --output {out}.wav", ["ffmpeg -i {in} -c:a pcm_s16le {out}.wav"]),
               ("5 min of MP3", "sound.mp3", "{in} --output {out}.wav", ["ffmpeg -i {in} -c:a pcm_s16le {out}.wav"])],
    "loudness": [("measure 10 min of WAV", "sound.wav", "{in}", ["ffmpeg -i {in} -af ebur128=peak=true:framelog=quiet -f null -"]),
                 ("make 1 min of WAV louder", "short.wav", "{in} --output {out} --target -20 --true-peak -1",
                  [f"ffmpeg -i {{in}} -af {LOUDNORM} -f null -", f"ffmpeg -i {{in}} -af {LOUDNORM}:{KNOWN} -ar 48000 {{out}}"])],
    "silence": [("10 min of WAV", "sound.wav", "{in} --threshold -60 --min-duration 0.5",
                 ["ffmpeg -i {in} -af silencedetect=n=-60dB:d=0.5 -f null -"])],
    "black": [("1 min of 1080p", "movie.mp4", "{in} --min-duration 0.1",
               ["ffmpeg -i {in} -an -vf blackdetect=d=0.1:pic_th=0.98:pix_th=0.10 -f null -"])],
    "frame": [("a picture in 1 min of 1080p", "movie.mp4", "{in} --output {out}.png --time 30.5",
               ["ffmpeg -ss 30.5 -i {in} -frames:v 1 {out}.png"])],
    "analyze": [("1 min of 1080p", "movie.mp4", "{in}",
                 [REPORT, KEYS, "ffmpeg -i {in} -vn -af silencedetect=n=-60dB:d=2,ebur128=peak=true:framelog=quiet -f null -"])],
}
NOISE = "anoisesrc=color=pink:amplitude=0.3:sample_rate=48000:duration={},aformat=channel_layouts=stereo"
SECONDS = {"plain.mp3": 300, "pcm.mov": 600, "sound.m4a": 300, "sound.mp3": 300, "sound.wav": 600, "short.wav": 60}


def make(name, path):
    """Write the material."""
    if name == "movie.mp4":
        media.movie(path, 1800, size=(1920, 1080), painted=[(900, 959, "black")])
        return
    noise = ["-f", "lavfi", "-i", NOISE.format(SECONDS[name])]
    kind = {"plain.mp3": ["-c:a", "libmp3lame", "-q:a", "2", "-write_xing", "0", "-id3v2_version", "0"],
            "sound.mp3": ["-c:a", "libmp3lame", "-b:a", "192k"], "sound.m4a": ["-c:a", "aac", "-b:a", "192k"]}
    ffmpeg(*noise, *kind.get(name, ["-c:a", "pcm_s16le"]), path)


# Linux counts the memory of the program that starts another one as memory of the
# other one. So a small program starts them.
STARTER = """
import os, sys, time
null = os.open(os.devnull, os.O_RDWR)
for line in sys.stdin:
    command = line.rstrip("\\n").split("\\0")
    begin = time.monotonic()
    pid = os.posix_spawnp(command[0], command, os.environ, file_actions=[(os.POSIX_SPAWN_DUP2, null, i) for i in range(3)])
    _, status, usage = os.wait4(pid, 0)
    print(time.monotonic() - begin, usage.ru_maxrss, os.waitstatus_to_exitcode(status), flush=True)
"""


class Stopwatch:
    def __init__(self):
        self.starter = subprocess.Popen([sys.executable, "-I", "-S", "-c", STARTER], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        # What a program without any memory of its own seems to need.
        self.least = self.run(["true"])[1]

    def run(self, command):
        """The seconds and the megabytes that a program needs."""
        self.starter.stdin.write("\0".join(command) + "\n")
        self.starter.stdin.flush()
        seconds, kilobytes, code = self.starter.stdout.readline().split()
        if code != "0":
            raise RuntimeError(f"exit code {code}: {' '.join(command)}")
        return float(seconds), int(kilobytes) / 1024

    def job(self, component, folder, name, ours, theirs):
        """(seconds, megabytes) of OMVA and of ffmpeg: the best time of the
        rounds, and the memory of the program that needs most."""
        source = folder("long-" + name, lambda path: make(name, path))
        files = {"{in}": source, "{list}": folder("again.txt"), "{out}": folder("out" + os.path.splitext(name)[1])}
        write(files["{list}"], f"file '{source}'\n".encode() * 3)

        def filled(line):
            words = line.split()
            for mark, path in files.items():
                words = [word.replace(mark, path) for word in words]
            return words[:1] + ["-y", "-nostdin"] + words[1:] if words[0] == "ffmpeg" else words

        sides = [[[os.path.join(PROGRAMS, component), *filled(ours)]], [filled(line) for line in theirs]]
        if "{out}" in ours:
            sides[0][0].append("--overwrite")
        rounds = [[[self.run(command) for command in side] for side in sides] for _ in range(ROUNDS)]
        return [(min(sum(seconds for seconds, _ in each[side]) for each in rounds),
                 max(megabytes for each in rounds for _, megabytes in each[side])) for side in (0, 1)]
