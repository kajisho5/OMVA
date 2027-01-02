"""The programs on AVI, FLV, Ogg, MPEG-PS, MXF, AIFF, CAF and AU, and on movies whose sound
is MP3 or not compressed. ffmpeg makes the files. What the programs give is compared with
the source, if the coding has no loss, or else with what ffmpeg decodes."""
import struct
import subprocess
import sys
import tempfile
from fractions import Fraction
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
import movies  # noqa: E402
from movies import program, run  # noqa: E402

FF = ("ffmpeg", "-v", "error", "-y", "-bitexact")
SECONDS = 2
VIDEO = ("-f", "lavfi", "-i", f"testsrc2=size=160x120:rate=25:duration={SECONDS}")
X264 = ("-c:v", "libx264", "-pix_fmt", "yuv420p", "-g", "20", "-preset", "fast")


def sound(rate=48000, channels=2):
    """A different tone in each channel, which a wrong order would exchange."""
    tones = "|".join(f"{0.1 * (c + 1):.1f}*sin({500 + 300 * c}*2*PI*t)" for c in range(channels))
    return ("-f", "lavfi", "-i", f"aevalsrc={tones}:s={rate}:d={SECONDS}")


def heard(path, form="s32le", *options):
    # With several threads, ffmpeg 9.1 decodes the first frame of some FLAC tracks wrongly.
    return run("ffmpeg", "-v", "error", "-threads", "1", "-i", path, "-map", "0:a:0", *options, "-f", form, "-c:a", f"pcm_{form}", "-")


def pictures(path):
    """The checksum of each decoded picture, in the order in which they are shown."""
    listed = run("ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "framemd5", "-")
    return [line.split(b",")[-1].strip() for line in listed.splitlines() if not line.startswith(b"#")]


def times(path, field="pts_time"):
    listed = run("ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", f"packet={field}", "-of", "csv=p=0", path)
    return sorted(float(line.strip(b",")) for line in listed.split())


def check_sound(path, folder, codec, is_exact):
    """All samples of decode, and those of a part that cut makes."""
    wav, part = folder / "a.wav", folder / "part.mp4"
    report = program("decode", path, "--output", wav, "--overwrite")
    if codec not in str(report):
        raise AssertionError((path, codec, report))
    for source, result in ((path, wav), (None, None)):
        if source is None:
            program("cut", path, "--start", "0.513", "--end", "1.207", "--output", part, "--overwrite")
            program("decode", part, "--output", wav, "--overwrite")
            source, result = part, wav
        ours, theirs = heard(result, "s16le"), heard(source, "s16le")
        if is_exact:
            ours, theirs = heard(result), heard(source)
        if is_exact and ours != theirs:
            raise AssertionError((path, source, "samples differ", len(ours), len(theirs)))
        a, b = (struct.unpack(f"<{len(data) // 2}h", data) for data in (ours, theirs))
        if len(a) != len(b) or not a or max(abs(x - y) for x, y in zip(a, b)) > 1:
            raise AssertionError((path, source, "samples differ", len(a), len(b)))


def check_pictures(path, folder, expected):
    """The pictures of copies, when they are shown, and what frame takes out."""
    # AVI counts the pictures in the order in which they are decoded. Some of its packets
    # are empty: then the picture in front of them is shown for longer.
    counted = times(path, "dts_time") if path.suffix == ".avi" else None
    for name in ("copy.mp4", "copy.mkv"):
        copy = folder / name
        program("remux", path, "--output", copy, "--overwrite")
        if pictures(copy) != expected:
            raise AssertionError((path, name, "other pictures", len(pictures(copy)), len(expected)))
        found = times(copy)
        begin = found[0]
        wanted = counted or [begin + number / 25 for number in range(len(expected))]
        if len(found) != len(wanted) or any(abs(a - b) > 0.0011 for a, b in zip(found, wanted)):
            raise AssertionError((path, name, "times", found))
    program("black", path)
    for number in (0, 7, 31):
        time = f"{wanted[number] + 0.02:.4f}"
        taken = folder / "frame.png"
        program("frame", path, "--time", time, "--output", taken, "--overwrite")
        whole = movies.decoded(taken, "rgb24")
        # The colours differ a little, as they are interpolated in another way.
        select = f"select=between(n\\,{max(0, number - 1)}\\,{number + 1})"
        near = movies.decoded(path, "rgb24", "-vf", select)
        errors = [movies.difference(whole, near[at:at + len(whole)]) for at in range(0, len(near), len(whole))]
        if errors.index(min(errors)) != min(number, 1):
            raise AssertionError((path, number, "another picture", errors))


def main():
    subprocess.run(["cargo", "build", "--release"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)

        def make(name, *options):
            run(*FF, *options, folder / name)
            return folder / name

        # ---- pictures and sound together
        both = {
            "h264.avi": ("h264", "mp3", *X264, "-bf", "0", "-c:a", "libmp3lame"),
            "b.avi": ("h264", "pcm_s16le", *X264, "-bf", "3", "-c:a", "pcm_s16le"),
            "open.avi": ("h264", "pcm_s24le", *X264, "-bf", "3", "-x264-params", "open-gop=1:b-pyramid=normal", "-c:a", "pcm_s24le"),
            "fields.avi": ("h264", "mp3", *X264, "-bf", "2", "-flags", "+ildct+ilme", "-x264-params", "tff=1", "-c:a", "libmp3lame"),
            "jpeg.avi": ("mjpeg", "pcm_u8", "-c:v", "mjpeg", "-pix_fmt", "yuvj420p", "-c:a", "pcm_u8"),
            "h264.flv": ("h264", "aac", *X264, "-c:a", "aac"),
            "mp3.flv": ("h264", "mp3", *X264, "-ar", "44100", "-c:a", "libmp3lame"),
            "ac3.vob": ("mpeg2video", "ac3", "-c:v", "mpeg2video", "-bf", "2", "-c:a", "ac3"),
            "pcm.mxf": ("mpeg2video", "pcm_s24le", "-c:v", "mpeg2video", "-bf", "2", "-c:a", "pcm_s24le"),
            "mp3.mp4": ("h264", "mp3", *X264, "-c:a", "libmp3lame"),
            "mp3.mkv": ("h264", "mp3", *X264, "-c:a", "libmp3lame"),
            "mp3.ts": ("h264", "mp3", *X264, "-c:a", "libmp3lame"),
        }
        for name, (picture, coding, *options) in both.items():
            path = make(name, *VIDEO, *sound(), *options)
            found = [stream["codec_name"] for stream in program("probe", path)["streams"]]
            if sorted(found) != sorted((picture, coding)):
                raise AssertionError((name, found))
            # Dynamic range and dither of AC-3 are its own (tests/ac3).
            if coding != "ac3":
                check_sound(path, folder, coding, coding.startswith("pcm"))
            check_pictures(path, folder, pictures(path))
        # This one leaves out three pictures, two of them in a row.
        path = make("held.avi", *VIDEO, "-vf", "select=not(between(n\\,5\\,6)+between(n\\,20\\,20))", "-fps_mode", "passthrough", *X264, "-bf", "2")
        if max(b - a for a, b in zip(times(path, "dts_time"), times(path, "dts_time")[1:])) < 0.1:
            raise AssertionError("no packet of this file is empty")
        check_pictures(path, folder, pictures(path))
        print("[OK] pictures and sound in AVI, FLV, MPEG-PS, MXF, and MP3 in MP4, MKV and TS")

        # ---- sound alone
        for coding in ("s8", "u8", "s16le", "s16be", "s24le", "s24be", "s32le", "s32be", "f32le", "f32be", "f64le", "f64be", "alaw", "mulaw"):
            check_sound(make("a.mov", *sound(44100), "-c:a", f"pcm_{coding}"), folder, coding, coding[0] != "f" and coding != "s32")
        for name, coding in (("a.mkv", "u8"), ("b.mkv", "s16be"), ("c.mkv", "s24le"), ("d.mkv", "f32le"), ("a.aiff", "s16be"), ("b.aiff", "s24be"),
                             ("c.aiff", "f32be"), ("a.caf", "s16le"), ("b.caf", "f64be"), ("a.au", "s16be"), ("b.au", "mulaw"), ("c.au", "alaw"), ("d.aiff", "mulaw"), ("c.caf", "alaw"), ("a.mp4", "s24le")):
            try:
                check_sound(make(name, *sound(), "-c:a", f"pcm_{coding}"), folder, coding, coding[0] != "f")
            except AssertionError as error:
                raise AssertionError((name, coding)) from error
        check_sound(make("six.mov", *sound(channels=6), "-c:a", "pcm_s24le"), folder, "pcm_s24le", True)
        check_sound(make("a.ogg", *sound(), "-c:a", "flac"), folder, "flac", True)
        # Frames so small that the data of one begin several frames in front of it.
        check_sound(make("small.mp4", *sound(24000, 1), "-c:a", "libmp3lame", "-b:a", "8k"), folder, "mp3", False)
        check_sound(make("vbr.mkv", *sound(32000), "-c:a", "libmp3lame", "-q:a", "9"), folder, "mp3", False)
        for name, options in (("opus.ogg", ("-c:a", "libopus")), ("vorbis.ogg", ("-c:a", "libvorbis"))):
            path = make(name, *sound(), *options)
            program("decode", path, "--output", folder / "no.wav", fails="unsupported_codec")
            program("remux", path, "--output", folder / "sound.mkv", "--overwrite")
            if heard(folder / "sound.mkv", "s16le") != heard(path, "s16le"):
                raise AssertionError((name, "the copy sounds different"))
        print("[OK] uncompressed sound of every depth, and MP3")

        # ---- what begins late, and pauses
        late = make("late.mkv", *VIDEO, "-itsoffset", "0.7", *sound(), *X264, "-c:a", "pcm_s16le")
        report = program("probe", late)["streams"][1]
        if abs(float(Fraction(str(report["start_time"]))) - 0.7) > 0.001:
            raise AssertionError(("late sound", report))
        check_sound(late, folder, "pcm_s16le", True)
        # ---- damage
        whole = (folder / "b.avi").read_bytes()
        cut = folder / "cut.avi"
        cut.write_bytes(whole[:len(whole) // 2])
        r = subprocess.run([ROOT / "target/release/remux", cut, "--output", folder / "cut.mp4"], capture_output=True)
        if r.returncode != 1 or (folder / "cut.mp4").exists():
            raise AssertionError(("a file that is cut off", r.returncode, r.stderr[:300]))
        # Where the sound is over, no frame is left that states which layer it has.
        for codec in ("libmp3lame", "mp2"):
            short = make("short.mp4", "-f", "lavfi", "-i", "testsrc2=size=64x48:duration=2", "-f", "lavfi", "-i", "sine=duration=0.5:sample_rate=48000",
                         "-c:v", "mjpeg", "-c:a", codec)
            program("cut", short, "--start", "1", "--end", "1.5", "--output", folder / "part.mp4", "--overwrite")
        print("[OK] late sound, sound that ends early, and a file that is cut off")


if __name__ == "__main__":
    main()
