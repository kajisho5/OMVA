"""Elementary stream framing, exact media clocks and decoded round trips."""
import argparse
from fractions import Fraction
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
PROGRAM = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "release/examples" / (
    "elementary.exe" if os.name == "nt" else "elementary")
FF = ["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-threads", "2"]


def run(*args):
    result = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90)
    assert result.returncode == 0, (args, result.stderr.decode(errors="replace")[-1000:])
    return result.stdout


def reject(*args):
    result = subprocess.run([PROGRAM, *args], capture_output=True, timeout=15)
    assert result.returncode != 0 and b"panicked" not in result.stderr, args
    assert json.loads(result.stderr)["error"]["message"]


def decoded(path, audio=False):
    output = ["-f", "s16le"] if audio else ["-fps_mode", "passthrough", "-f", "rawvideo"]
    return run(*FF, "-i", path, *output, "-")


def timing(path):
    info = run(PROGRAM, "inspect", path).decode().splitlines()
    _, number, name, scale, count, active = info.pop(0).split()
    assert active == "true" and number == "0" and len(info) == int(count)
    return name, int(scale), [tuple(map(int, line.split())) for line in info]


def check_order(path, table):
    # Frame packet positions give an independent decoding-to-display
    # permutation even when the elementary stream has no PTS fields.
    frames = json.loads(run("ffprobe", "-v", "error", "-select_streams", "v:0",
                            "-show_entries", "frame=pkt_pos", "-of", "json", path))["frames"]
    pos = [int(f["pkt_pos"]) for f in frames]
    assert len(set(pos)) == len(table)
    order = sorted(range(len(pos)), key=pos.__getitem__)
    actual = sorted(range(len(table)), key=lambda i: table[i][1])
    assert [order[i] for i in actual] == list(range(len(table))), (path, order, actual)


def video(folder, name, codec, mux, *options, supplied=False):
    source = folder / ("input." + name)
    movie = folder / (name + ".mp4")
    back = folder / ("output." + name)
    count = 16 if name == "vvc" else 30
    rate = "25/1" if name == "vvc" else "30000/1001"
    run(*FF, "-f", "lavfi", "-i", "testsrc2=160x96:r="+rate, "-frames:v", str(count),
        "-threads", "2", "-g", "20", "-c:v", codec, *options, "-f", mux, source)
    if supplied:
        reject("read", name, source, movie)
        assert not movie.exists()
    run(PROGRAM, "read", name, source, movie, *([rate] if supplied else []))
    _, scale, table = timing(movie)
    assert len(table) == count
    interval = Fraction(scale, 1)/Fraction(rate)
    assert all(d == n*interval and size and duration == interval
               for n, (d, _, duration, size, _) in enumerate(table))
    stamps = sorted(row[1] for row in table)
    assert [s-stamps[0] for s in stamps] == [interval*i for i in range(count)]
    if name in ("h264", "hevc", "mpeg1", "mpeg2", "vvc"):
        check_order(source, table)
    run(PROGRAM, "write", name, movie, back)
    raw = decoded(source)
    assert raw and decoded(back) == raw
    if name != "vvc":
        assert decoded(movie) == raw
    if name.startswith("ivf"):
        assert source.read_bytes() == back.read_bytes()
    print("ok", name, count, "frames", rate, "fps", len(raw), "decoded bytes")
    return source


def audio(folder, name, codec, tagged=False):
    stem = name + ("-tagged" if tagged else "")
    source = folder / ("source."+stem)
    movie = folder / (stem+".mp4")
    back = folder / ("output."+stem)
    extra = ["-write_xing", "0", "-id3v2_version", "0"] if name == "mp3" and not tagged else []
    run(*FF, "-f", "lavfi", "-i", "sine=frequency=997:sample_rate=44100:duration=0.5",
        "-c:a", codec, "-b:a", "192k", *extra, "-f", name, source)
    run(PROGRAM, "read", name, source, movie)
    run(PROGRAM, "write", name, movie, back)
    _, scale, table = timing(movie)
    step = {"mp3": 1152, "adts": 1024, "ac3": 1536, "eac3": 1536}[name]
    assert scale == 44100 and len(table) > 1
    assert all(d == p == i*step and dur == step for i, (d,p,dur,_,_) in enumerate(table))
    pcm = decoded(source, True)
    assert pcm and decoded(movie, True) == pcm
    if tagged:
        assert len(pcm) == 44100
        assert source.read_bytes().endswith(back.read_bytes())
        assert pcm in decoded(back, True)
    else:
        assert back.read_bytes() == source.read_bytes()
        assert decoded(back, True) == pcm
    print("ok", stem, len(table), "frames", len(pcm)//2, "samples")


def order_type_one(folder):
    """H.264 §8.2.1.2. I_PCM blocks make every output POC directly visible."""
    def ue(n):
        v = bin(n+1)[2:]
        return "0"*(len(v)-1)+v

    def se(n):
        return ue(2*abs(n)-(n > 0))

    def align(s):
        return s+"0"*(-len(s) % 8)

    def nal(tag, bits):
        bits = align(bits+"1")
        payload = bytearray()
        for i in range(0, len(bits), 8):
            x = int(bits[i:i+8], 2)
            if payload.endswith(b"\0\0") and x <= 3:
                payload.append(3)
            payload.append(x)
        return b"\0\0\0\1"+bytes([tag])+payload

    def picture(kind, number, luma, zero):
        tag, coding, mb = {"I": (101,2,25), "P": (65,0,30), "B": (1,1,48)}[kind]
        bits = ue(0)+ue(coding)+ue(0)+format(number % 16, "04b")
        if kind == "I":
            bits += ue(0)
        bits += "" if zero else se(0)*2
        bits += {"I":"00", "P":"000", "B":"0000"}[kind]+se(0)
        if kind != "I":
            bits += ue(0)
        return nal(tag, align(bits+ue(mb))+format(luma, "08b")*256+"10000000"*128)

    for zero in (False, True):
        sps = ("010011010000000000001010"+ue(0)*2+ue(1)+str(int(zero))+
               se(-2)+se(1)+ue(1)+se(4)+ue(3)+"0"+ue(0)*2+"1100")
        pps = ue(0)*2+"01"+ue(0)*3+"000"+se(0)*3+"000"
        data = bytearray(nal(103,sps)+nal(104,pps)+picture("I",0,20,zero))
        for i in range(1,19):
            data += picture("P",i,20+10*i,zero)+picture("B",i+1,15+10*i,zero)
        source = folder / f"cycle-{zero}.264"
        movie = folder / f"cycle-{zero}.mp4"
        source.write_bytes(data)
        reject("read","h264",source,movie)
        run(PROGRAM,"read","h264",source,movie,"25/1")
        _,scale,table = timing(movie)
        assert scale == 25 and len(table) == 37
        expected = [0]+[n for i in range(1,19) for n in (2*i,2*i-1)]
        assert [s[1]-table[0][1] for s in table] == expected
        raw = decoded(movie)
        assert raw[::384] == bytes(range(20,201,5))
    print("ok AVC type 1 display cycles and frame number wraps")


def damage(folder, ivf):
    # Keep the IVF signature and time base. Each distinct size exceeds
    # what is actually available for the first record.
    header = ivf.read_bytes()[:44]
    batch = folder / "bad.batch"
    cases = {header[:32]+struct.pack("<I", size)+header[36:] for size in range(1,2049)}
    for offset, length in [(12,2), (14,2), (16,4), (20,4), (24,4)]:
        cases.add(header[:offset]+bytes(length)+header[offset+length:])
    cases.update(header[:n] for n in range(1,44))
    batch.write_bytes(b"".join(struct.pack("<I", len(p))+p for p in sorted(cases)))
    assert int(run(PROGRAM, "reject", "ivf-vp9", batch)) == len(cases)
    target = folder / "unwritten.mp4"
    for name in ("h264","hevc","vvc","mpeg1","mpeg2","ivf-av1","ivf-vp8","ivf-vp9",
                 "obu","mp3","adts","ac3","eac3"):
        bad = folder / "bad"
        bad.write_bytes(b"\0\0\1")
        reject("read", name, bad, target)
        assert not target.exists()
    reject("read", "h264", folder/"input.h264", target, "24/1")
    assert not target.exists()
    print("ok", len(cases), "distinct IVF errors and all truncated formats")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--no-build", action="store_true")
    if not parser.parse_args().no_build:
        subprocess.run(["cargo","build","--release","--example","elementary"], cwd=ROOT, check=True)
    print(run("ffmpeg","-version").decode().splitlines()[0])
    with tempfile.TemporaryDirectory() as path:
        folder = Path(path)
        video(folder, "h264", "libx264", "h264", "-x264-params", "force-cfr=1")
        video(folder, "hevc", "libx265", "hevc", "-x265-params", "pools=1:log-level=error", supplied=True)
        video(folder, "mpeg1", "mpeg1video", "mpeg1video", "-bf", "2")
        video(folder, "mpeg2", "mpeg2video", "mpeg2video", "-bf", "2")
        video(folder, "ivf-av1", "libaom-av1", "ivf", "-cpu-used", "8")
        video(folder, "obu", "libaom-av1", "obu", "-cpu-used", "8", supplied=True)
        video(folder, "ivf-vp8", "libvpx", "ivf", "-cpu-used", "8")
        ivf = video(folder, "ivf-vp9", "libvpx-vp9", "ivf", "-cpu-used", "8")
        for name,codec in [("ac3","ac3"),("eac3","eac3"),("adts","aac"),("mp3","libmp3lame")]:
            audio(folder, name, codec)
        audio(folder,"mp3","libmp3lame",True)
        video(folder, "vvc", "libvvenc", "vvc", "-preset", "faster", "-pix_fmt", "yuv420p10le")
        order_type_one(folder)
        damage(folder, ivf)


if __name__ == "__main__":
    main()
