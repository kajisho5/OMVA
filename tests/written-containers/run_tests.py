"""Movies written to AVI, FLV, Ogg, MPEG program and transport streams, MXF, AIFF, CAF, AU,
RF64 and BW64. ffmpeg makes the sources and decodes every result: all pictures and samples
have to be those of the source, and every packet has to come at its time."""
import json
import struct
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests"))
from movies import program, run  # noqa: E402

FF = ("ffmpeg", "-v", "error", "-y", "-bitexact")
VIDEO = ("-f", "lavfi", "-i", "testsrc2=s=160x120:r=30000/1001:d=2")
SOUND = ("-f", "lavfi", "-i", "aevalsrc=0.3*sin(2*PI*440*t)|0.2*sin(2*PI*900*t):s=48000:d=2")
X264 = ("-c:v", "libx264", "-preset", "fast", "-pix_fmt", "yuv420p", "-g", "20")
EXACT = ("aiff", "aifc", "caf", "au", "rf64", "bw64")
ENDINGS = ("avi", "flv", "ogg", "mpg", "ts", "mxf", *EXACT)
# For each source: how ffmpeg makes it, and what it can be written to.
SOURCES = {
    "h264_aac.mp4": ((*VIDEO, *SOUND, *X264, "-c:a", "aac"), ("avi", "flv", "ts")),
    "h264_ac3.mp4": ((*VIDEO, *SOUND, *X264, "-bf", "0", "-c:a", "ac3"), ("avi", "flv", "ts")),
    "hevc_eac3.mp4": ((*VIDEO, *SOUND, "-c:v", "libx265", "-x265-params", "log-level=none", "-tag:v", "hvc1", "-pix_fmt", "yuv420p", "-g", "20", "-c:a", "eac3"), ("flv",)),
    "mpeg2_mp2.mkv": ((*VIDEO, *SOUND, "-c:v", "mpeg2video", "-q:v", "4", "-bf", "2", "-c:a", "mp2"), ("avi", "mpg", "ts")),
    "mpeg4_mp3.mp4": ((*VIDEO, *SOUND, "-c:v", "mpeg4", "-q:v", "4", "-bf", "2", "-c:a", "libmp3lame"), ("avi",)),
    "mjpeg_s24.mov": ((*VIDEO, *SOUND, "-c:v", "mjpeg", "-q:v", "4", "-c:a", "pcm_s24le"), ("avi",)),
    "vp9_opus.webm": ((*VIDEO, *SOUND, "-c:v", "libvpx-vp9", "-cpu-used", "8", "-b:v", "500k", "-c:a", "libopus"), ("flv",)),
    "flac.mka": ((*SOUND, "-c:a", "flac"), ("flv", "ogg")),
    "opus.mka": ((*SOUND, "-c:a", "libopus"), ("flv", "ogg")),
    "vorbis.mka": ((*SOUND, "-c:a", "libvorbis"), ("ogg",)),
    "s16be.mov": ((*SOUND, "-c:a", "pcm_s16be"), ("avi", "mxf", *EXACT)),
    "s24.mkv": ((*SOUND, "-c:a", "pcm_s24le"), ("avi", "mxf", *EXACT)),
    "f32.mov": ((*SOUND, "-c:a", "pcm_f32le"), ("avi", *EXACT[1:])),
    "alaw.mov": ((*SOUND, "-c:a", "pcm_alaw"), ("avi",)),
    "ac3.mka": ((*SOUND, "-c:a", "ac3"), ("avi", "flv", "mpg", "ts")),
    "u8.mkv": ((*SOUND, "-c:a", "pcm_u8"), ("avi", "aiff", "aifc", "au", "rf64", "bw64")),
}


def decoded(path, kind, *options):
    """The checksums of the pictures, or the one of all samples, also of those that the
    container says should not be heard: not every container can say that."""
    # With several threads, ffmpeg 9.1 decodes the first frame of some FLAC tracks wrongly.
    source = ("ffmpeg", "-v", "error", "-threads", "1", "-flags2", "+skip_manual", *options, "-i", path)
    if kind == "a":
        return run(*source, "-map", "0:a", "-c:a", "pcm_s32le", "-f", "md5", "-")
    listed = run(*source, "-map", "0:v", "-fps_mode", "passthrough", "-pix_fmt", "yuv420p", "-f", "framemd5", "-")
    return [line.split(b",")[-1].strip() for line in listed.splitlines() if not line.startswith(b"#")]


def times(path, field="pts_time"):
    """In the order of decoding, as a decoder hides a wrong order."""
    listed = run("ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", f"packet={field}", "-of", "csv=p=0", path)
    return [line.decode().split(",")[0] for line in listed.split()]


def refused(sources, path, words="", name="remux"):
    """A file that cannot be written is refused with a reason, and leaves nothing behind."""
    r = subprocess.run([ROOT / "target/release" / name, *(sources if isinstance(sources, list) else [sources]), "--output", path], capture_output=True, text=True, timeout=60)
    error = json.loads(r.stderr)["error"] if r.returncode == 1 else {"code": "", "message": ""}
    if not error["code"].startswith("unsupported_") or words not in error["message"] or path.exists():
        raise AssertionError((path, r.returncode, r.stderr[:400]))


def check(source, ending, folder):
    path = folder / f"{source.replace('.', '-')}.{ending}"
    if ending not in SOURCES[source][1]:
        refused(folder / source, path)
        return 0
    program("remux", folder / source, "--output", path)
    kinds = ("v" if "_" in source else "") + "a"
    for kind in kinds:
        if not decoded(folder / source, kind) or decoded(folder / source, kind) != decoded(path, kind):
            raise AssertionError((path, "other pictures" if kind == "v" else "other samples"))
    if "v" in kinds:
        # AVI has no times but the order in which the pictures are decoded.
        field = "dts_time" if ending == "avi" else "pts_time"
        ours, theirs = times(path, field), times(folder / source, field)
        if ending == "avi":
            theirs = [str(number * 1001 / 30000) for number in range(len(theirs))]
        offsets = [float(a) - float(b) for a, b in zip(ours, theirs, strict=True)]
        if max(offsets) - min(offsets) > 0.0021:
            raise AssertionError((path, "times", min(offsets), max(offsets)))
    # The same media takes about as many bytes as in a file of ffmpeg.
    other = folder / f"ffmpeg-{path.name}"
    subprocess.run([*FF, *(("-rf64", "always") if ending in ("rf64", "bw64") else ()), "-i", folder / source, "-c", "copy", "-strict", "-2",
                    "-f", {"mpg": "mpeg", "ts": "mpegts", "rf64": "wav", "bw64": "wav", "aifc": "aiff"}.get(ending, ending), other], capture_output=True)
    # It does not write every combination. AVI needs 2 KiB for the second index.
    theirs = other.stat().st_size if other.exists() else 0
    if theirs > 20000 and path.stat().st_size > 1.25 * theirs:
        raise AssertionError((path, "bytes", path.stat().st_size, theirs))
    # Our own programs read it, and find the same tracks.
    # AIFF has samples of 8 bits with a sign.
    names = [sorted(stream["codec_name"].removesuffix("le").removesuffix("be").replace("_s8", "_u8") for stream in program("probe", file)["streams"]) for file in (path, folder / source)]
    if names[0] != names[1]:
        raise AssertionError((path, names))
    return 1


def check_losses(folder):
    """What a format has no place for is refused or named."""
    source, out = folder / "h264_aac.mp4", folder / "named.avi"
    report = program("remux", source, "--output", out)
    if not any("should not be heard" in entry for entry in report["not_carried_over"]):
        raise AssertionError(report["not_carried_over"])
    turned = folder / "turned.mp4"
    run(*FF, "-display_rotation", "90", "-i", source, "-c", "copy", turned)
    for ending in ("avi", "flv", "ts"):
        report = program("remux", turned, "--output", folder / f"turned.{ending}")
        if not any("rotation" in entry or "tkhd" in entry or "matrix" in entry for entry in report["not_carried_over"]):
            raise AssertionError((ending, report["not_carried_over"]))
    # Pictures in front of the beginning can only be hidden by an edit list.
    hidden = folder / "hidden.mp4"
    program("cut", source, "--start", "0.5", "--end", "1.5", "--output", hidden)
    for ending in ("avi", "flv", "ts"):
        refused(hidden, folder / f"hidden.{ending}")
    # Chapters, and what is in the file beside the movie.
    chapters = folder / "chapters.txt"
    chapters.write_text(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=first\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1000\nEND=2000\ntitle=second\n")
    rich = folder / "rich.mp4"
    run(*FF, "-i", source, "-i", chapters, "-map", "0", "-map_chapters", "1", "-c", "copy", rich)
    rich.write_bytes(rich.read_bytes() + struct.pack(">I4s", 28, b"uuid") + bytes(20))
    for ending in ("avi", "flv", "ts"):
        named = str(program("remux", rich, "--output", folder / f"rich.{ending}")["not_carried_over"])
        if "chpl" not in named or "uuid" not in named:
            raise AssertionError((ending, named))
    # Sound that ends long after the pictures do cannot be in an MXF file with them.
    uneven = folder / "uneven.mov"
    run(*FF, *VIDEO, *SOUND, "-filter:a", "apad=pad_dur=1", *X264, "-c:a", "pcm_s16le", uneven)
    refused(uneven, folder / "uneven.mxf", "end together")
    # Sound that ends long before the pictures do.
    path, out = folder / "short.mkv", folder / "short.ts"
    run(*FF, *VIDEO, *SOUND, "-filter:a", "atrim=end=0.7", *X264, "-c:a", "ac3", path)
    program("remux", path, "--output", out)
    if decoded(path, "v") != decoded(out, "v") or decoded(path, "a") != decoded(out, "a"):
        raise AssertionError("other pictures or samples beside a short sound")
    # Both tracks begin within a unit of AVI, and the distance changes by nearly half of each.
    alone, late, out = folder / "alone.mp4", folder / "late.mp4", folder / "late.avi"
    run(*FF, *VIDEO, *SOUND, *X264, "-r", "25", "-c:a", "libmp3lame", alone)
    run(*FF, "-itsoffset", "0.019", "-i", alone, "-itsoffset", "0.040", "-i", alone, "-map", "0:v", "-map", "1:a", "-c", "copy", late)
    if not any("the track begins" in entry for entry in program("remux", late, "--output", out)["not_carried_over"]):
        raise AssertionError("another beginning is not named")


def check_programs(folder):
    """The other programs that write movies write these formats, too."""
    source, part = folder / "h264_aac.mp4", folder / "part.ts"
    whole = decoded(source, "v")
    program("cut", source, "--start", "0", "--end", "1.0", "--output", part)
    if not 30 <= len(decoded(part, "v")) < 60 or decoded(part, "v") != whole[:len(decoded(part, "v"))]:
        raise AssertionError("other pictures in the part")
    both = folder / "both.avi"
    program("join", folder / "s16be.mov", folder / "s16be.mov", "--output", both)
    samples = lambda file: run("ffmpeg", "-v", "error", "-i", file, "-f", "s16le", "-")
    if samples(both) != samples(folder / "s16be.mov") * 2:
        raise AssertionError("other samples in the joined file")
    # Every clip begins with samples of AAC that are not to be heard.
    refused([source, source], folder / "both.flv", "several pieces", "join")
    smaller = folder / "smaller.ts"
    program("convert", source, "--size", "80x60", "--output", smaller)
    if len(decoded(smaller, "v")) != len(whole):
        raise AssertionError("other pictures in the converted file")


def check_clock(folder):
    """The clock of an MPEG stream does not turn round behind the start."""
    for ending in ("ts", "mpg"):
        listed = run("ffprobe", "-v", "error", "-show_entries", "packet=dts_time", "-of", "csv=p=0", folder / f"mpeg2_mp2-mkv.{ending}")
        found = [float(line.split(b",")[0]) for line in listed.split()]
        if not 0 <= min(found) <= max(found) < 5:
            raise AssertionError((ending, min(found), max(found)))


def main():
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        with ThreadPoolExecutor(4) as pool:
            list(pool.map(lambda item: run(*FF, *item[1][0], "-strict", "-2", folder / item[0]), SOURCES.items()))
            jobs = [(source, ending, folder) for source in SOURCES for ending in ENDINGS]
            written = sum(pool.map(lambda job: check(*job), jobs))
        print(f"[OK] {written} files written and read by ffmpeg, {len(jobs) - written} refused")
        check_clock(folder)
        check_losses(folder)
        check_programs(folder)
        print("[OK] clocks, losses, and the other programs")


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release"], cwd=ROOT, check=True)
    main()
