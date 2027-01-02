"""Only generated signals and local manifest references."""
import json
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "release" / "examples" / "full_hls_dash"
KEY = bytes(range(16))


def run(*args, cwd):
    return subprocess.run(args, cwd=cwd, check=True, stdout=subprocess.PIPE,
                          timeout=100, text=True).stdout


def streams(folder, path, *options):
    report = json.loads(run("ffprobe", "-v", "error", *options,
                            "-show_packets", "-show_streams", "-show_entries",
                            "stream=index,codec_name,time_base:packet=stream_index,pts,dts,duration,size,data_hash",
                            "-show_data_hash", "sha256", "-of", "json", path, cwd=folder))
    result = []
    for track in report["streams"]:
        packets = [tuple(p[k] for k in ("pts", "dts", "duration", "size", "data_hash"))
                   for p in report["packets"] if p["stream_index"] == track["index"]]
        assert packets
        result.append((track["codec_name"], track["time_base"], packets))
    return sorted(result)


def local_read(folder, path, original):
    summary = run(EXE, "--open", path, cwd=folder)
    expected = [f"{c} {len(ps)} {sum(int(p[3]) for p in ps)}" for c, _, ps in original]
    assert sorted(summary.splitlines()) == sorted(expected), (summary, expected)


def verify(folder, name, inputs, flags=()):
    run(EXE, name, "1000", *inputs, *flags, cwd=folder)
    dest = folder / name
    original = sorted(t for movie in inputs for t in streams(folder, movie))
    assert any(p[0] != p[1] for codec, _, packets in original if codec == "h264" for p in packets)
    if flags:
        assert not (dest / "media.key").exists()
        (dest / "media.key").write_bytes(KEY)
        if inputs == ["in.mp4"]:
            assert (dest / "v0-1.m4s").read_bytes() != (folder / "clear/v0-1.m4s").read_bytes()
        assert b"cbcs" in (dest / "a0-init.mp4").read_bytes()
        assert b"senc" in (dest / "v0-1.m4s").read_bytes()
        if flags[0] == "--aes-128":
            assert (dest / "hv0-1.m4s").stat().st_size % 16 == 0
    for path in ["master.m3u8", "manifest.mpd"]:
        options = []
        if path.endswith(".m3u8"):
            options = ["-allowed_extensions", "ALL"]
        elif flags:
            options = ["-cenc_decryption_key", KEY.hex()]
        if not flags:
            local_read(dest, path, original)
        actual = streams(dest, path, *options)
        assert len(actual) == len(original), (name, path, len(actual), len(original))
        for (codec, base, packets), (c, b, out) in zip(original, actual):
            assert (codec, base, len(packets)) == (c, b, len(out)), (name, path, codec, base, b, len(packets), len(out))
            for i, (a, o) in enumerate(zip(packets, out)):
                assert a == o, (name, path, codec, i, a, o)
        run("ffmpeg", "-v", "error", "-xerror", *options, "-i", path, "-map", "0", "-f", "null", "-", cwd=dest)
        print(name, path, sum(len(x[2]) for x in actual), "packets match")


def test(folder):
    def ff(*args):
        run("ffmpeg", "-v", "error", *args, cwd=folder)

    codec = ["-c:v", "libx264", "-g", "25", "-bf", "3", "-x264-params", "scenecut=0"]
    ff("-f", "lavfi", "-i", "testsrc2=size=320x192:rate=25:duration=5",
       "-f", "lavfi", "-i", "sine=frequency=440:duration=5:sample_rate=48000",
       *codec, "-c:a", "aac", "in.mp4")
    ff("-i", "in.mp4", "-c", "copy", "-movflags", "+negative_cts_offsets", "signed.mp4")
    ff("-i", "in.mp4", "-an", "-vf", "scale=160:96", *codec, "small.mp4")
    ff("-i", "in.mp4", "-f", "lavfi", "-i", "sine=frequency=800:duration=5:sample_rate=44100",
       "-map", "0", "-map", "1:a", "-c", "copy", "-c:a:1", "aac", "dual.mp4")
    verify(folder, "clear", ["in.mp4"])
    verify(folder, "signed", ["signed.mp4"])
    verify(folder, "multi", ["dual.mp4", "small.mp4"])
    (folder / "fixture.key").write_bytes(KEY)
    for mode in ("aes-128", "sample-aes"):
        verify(folder, mode, ["in.mp4"], ["--" + mode, "fixture.key", "media.key", "12"*16, "34"*16])
    ff("-f", "lavfi", "-i", "testsrc2=size=320x192:rate=30000/1001:duration=4",
       "-f", "lavfi", "-i", "sine=frequency=660:duration=4:sample_rate=44100",
       "-c:v", "libx264", "-g", "30", "-bf", "5", "-x264-params", "scenecut=0:slices=4", "-c:a", "aac", "ntsc.mp4")
    verify(folder, "sliced", ["ntsc.mp4"], ["--sample-aes", "fixture.key", "media.key", "23"*16, "56"*16])
    run(EXE, "live", "1000", "in.mp4", "--live", "2", "3", "2000-01-01T00:00:00Z", "2000-01-01T00:00:04Z", cwd=folder)
    live = run(EXE, "--read", "live/v0.m3u8", "live/manifest.mpd", cwd=folder)
    assert "media 3 false" in live and "representation v0 12800 3 true" in live
    assert "v0-1.m4s" not in live and "2 12800 12800 v0-2.m4s" in live
    ff("-i", "in.mp4", "-c", "copy", "-f", "dash", "-seg_duration", "1", "-hls_playlist", "1", "ref.mpd")
    ref = run(EXE, "--read", "ref.mpd", "master.m3u8", "media_0.m3u8", "media_1.m3u8", cwd=folder)
    assert "variant media_0.m3u8" in ref and "audio group_A1 media_1.m3u8" in ref
    assert "representation 0 12800 5 false" in ref and "representation 1 48000" in ref
    for path in ["ref.mpd", "master.m3u8"]:
        local_read(folder, path, streams(folder, "in.mp4"))
    for segment in folder.glob("chunk*.m4s"):
        assert ref.count(segment.name) == 2, segment
    print("live window and FFmpeg-authored playlists match")


if __name__ == "__main__":
    run("cargo", "build", "--release", "--example", "full_hls_dash", cwd=ROOT)
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(tmp))
