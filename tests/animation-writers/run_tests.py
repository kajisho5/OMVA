"""Animation timing, rectangle composition and independent bitstream checks."""
import argparse
from fractions import Fraction
import json
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import zlib

ROOT = Path(__file__).resolve().parents[2]
PROGRAM = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "release/examples" / (
    "animation_writers.exe" if os.name == "nt" else "animation_writers")
W,H = 31,19
DELAYS = [100,70,120,240,30,60]
TRANSPARENT = bytes(4)
GOLD = bytes([255,193,5,255])
BLUE = bytes([0,0,255,255])


def run(*args):
    p = subprocess.run(args, capture_output=True, timeout=60)
    assert p.returncode == 0, (args, p.stderr[-800:])
    return p.stdout


def reject(*args):
    p = subprocess.run([PROGRAM,*args], capture_output=True, timeout=15)
    assert p.returncode != 0 and b"panicked" not in p.stderr, args
    assert json.loads(p.stderr)["error"]["message"]


def visible(data):
    # The GIF transparent index carries no RGB value. Compare the color
    # that a viewer can observe, keeping every nonzero alpha intact.
    rgba = bytearray(data)
    for i in range(0,len(rgba),4):
        if not rgba[i+3]:
            rgba[i:i+3] = bytes(3)
    return bytes(rgba)


def signal(alpha):
    # A moving opaque patch, a hold, an erasure, a distant corner
    # change, then a completely cleared canvas.
    frames = []
    for i in range(6):
        canvas = bytearray((TRANSPARENT if alpha else BLUE)*(W*H))
        if i < 5:
            left = [1,3,3,5,5][i]
            for y in range(5,11):
                for x in range(left,left+8):
                    j = 4*(y*W+x)
                    canvas[j:j+4] = GOLD
        if i == 4:
            canvas[-4:] = BLUE if alpha else GOLD
        frames.append(bytes(canvas))
    return frames


def gif_rects(file):
    data = file.read_bytes()
    assert data[:6] == b"GIF89a"
    pos = 13 + (3 << ((data[10]&7)+1) if data[10]&128 else 0)
    result = []
    while data[pos] != 59:
        if data[pos] == 44:
            x,y,w,h,flags = struct.unpack_from("<4HB",data,pos+1)
            result.append((x,y,w,h))
            pos += 11 + (3 << ((flags&7)+1) if flags&128 else 0)
        else:
            assert data[pos] == 33
            pos += 2
        while data[pos]:
            pos += 1+data[pos]
        pos += 1
    return result


def roundtrip(folder, label, fmt, frames, delays=DELAYS, scale=1000, plays=3, exact=True):
    src = folder / (label+".in")
    out = folder / (label+"."+fmt)
    raw = folder / (label+".rgba")
    src.write_bytes(b"".join(frames))
    args = (PROGRAM,"encode",fmt,str(W),str(H),str(scale),str(plays),",".join(map(str,delays)),src)
    run(*args,out)
    copy = folder / (label+".again")
    run(*args,copy)
    assert copy.read_bytes() == out.read_bytes()
    info = run(PROGRAM,"decode",fmt,out,raw).decode().splitlines()
    assert info[0] == f"{W} {H} 8 {plays}", info
    assert [Fraction(x) for x in info[1:]] == [Fraction(n,scale) for n in delays]
    data = raw.read_bytes()
    assert len(data) == len(frames)*W*H*4
    if exact:
        assert data == src.read_bytes(), label
    ff = run("ffmpeg","-nostdin","-v","error","-xerror","-ignore_loop","1","-i",out,
             "-fps_mode","passthrough","-pix_fmt","rgba","-f","rawvideo","-")
    assert visible(ff) == visible(data), (label,len(ff),len(data))
    if fmt.startswith("gif"):
        rects = gif_rects(out)
        assert len(rects) == len(frames)
        if exact:
            assert any(w*h < W*H for x,y,w,h in rects[1:])
    print("ok",label,len(data),"bytes",plays,"plays",flush=True)
    return out,data


def chunk(tag,data):
    return struct.pack(">I",len(data))+tag+data+struct.pack(">I",zlib.crc32(tag+data))


def composite(folder):
    # PNG Third Edition §11.3.6. A half-opacity red pixel over
    # opaque blue gives (128,0,127,255), with no rounding ambiguity.
    stream = bytearray(b"\x89PNG\r\n\x1a\n")
    stream += chunk(b"IHDR",struct.pack(">2I5B",3,1,8,6,0,0,0))
    stream += chunk(b"acTL",struct.pack(">II",4,2))
    red = bytes([255,0,0,128])
    blend = bytes([128,0,127,255])
    frames = [(0,BLUE*3,0,0),(1,red,2,1),(2,GOLD,1,0),(0,TRANSPARENT,0,0)]
    expected = [BLUE*3,BLUE+blend+BLUE,BLUE*2+GOLD,TRANSPARENT+BLUE+TRANSPARENT]
    n = 0
    for i,(x,pixels,dispose,over) in enumerate(frames):
        control = struct.pack(">5I2H2B",n,len(pixels)//4,1,x,0,10,0,dispose,over)
        stream += chunk(b"fcTL",control)
        n += 1
        data = zlib.compress(b"\0"+pixels)
        if i == 0:
            stream += chunk(b"IDAT",data)
        else:
            stream += chunk(b"fdAT",struct.pack(">I",n)+data)
            n += 1
    stream += chunk(b"IEND",b"")
    file = folder / "composition.apng"
    file.write_bytes(stream)
    raw = folder / "composition.rgba"
    info = run(PROGRAM,"decode","apng",file,raw).decode().splitlines()
    assert info == ["3 1 8 2"]+["10/100"]*4, info
    assert raw.read_bytes() == b"".join(expected)
    print("ok independent APNG blend, restore and clear")


def bad_files(folder, file):
    data = file.read_bytes()
    bad = set(data[:i] for i in range(len(data)))
    # Different declared counts with valid CRCs. None match the
    # six actual fcTL chunks. Huge values cannot direct allocations.
    offset = data.index(b"acTL")-4
    for n in range(2048):
        control = chunk(b"acTL",struct.pack(">II",0x7fffffff-n,3))
        bad.add(data[:offset]+control+data[offset+20:])
    for i in range(min(2048,8*len(data))):
        a = bytearray(data)
        a[i//8] ^= 1 << (i%8)
        bad.add(bytes(a))
    batch = folder / "damaged"
    batch.write_bytes(b"".join(struct.pack("<I",len(b))+b for b in sorted(bad)))
    assert int(run(PROGRAM,"reject-apng",batch)) == len(bad)
    print("ok rejected",len(bad),"distinct damaged APNGs")
    src = folder / "apng-clear.in"
    out = folder / "untouched"
    reject("encode","gif","31","19","1000","1","10,10,11,10,10,10",src,out)
    reject("encode","webp","31","19","1000","65536","10,10,10,10,10,10",src,out)
    reject("encode","apng","31","19","90000","1","1,1,1,1,1,1",src,out)
    reject("encode","gif","31","19","1000","1","10,10,10,10,10,10",folder/"apng-alpha.in",out)
    assert not out.exists()


def suite(folder):
    for fmt in ("gif","apng","webp"):
        roundtrip(folder,fmt+"-opaque",fmt,signal(False),plays=1)
        file,_ = roundtrip(folder,fmt+"-clear",fmt,signal(True))
        if fmt=="apng":
            broken = file
        if fmt!="gif":
            frames = [x.replace(GOLD,bytes([255,0,0,128])) for x in signal(True)]
            roundtrip(folder,fmt+"-alpha",fmt,frames,plays=0)
    roundtrip(folder,"fraction","apng",signal(True),[1001]*6,30000)
    ramps = [b"".join(bytes([(x*8+i)%256,y*13,(x*5+y*3)%256,255])
                      for y in range(H) for x in range(W)) for i in (0,2,4)]
    _,a = roundtrip(folder,"dither","gif",ramps,[80]*3,plays=0,exact=False)
    _,b = roundtrip(folder,"plain","gif-plain",ramps,[80]*3,plays=0,exact=False)
    assert a != b
    for data in (a,b):
        assert len(set(data[i:i+4] for i in range(0,W*H*4,4))) <= 256
        assert max(abs(x-y) for x,y in zip(data,b"".join(ramps))) < 64
    composite(folder)
    bad_files(folder,broken)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--no-build",action="store_true")
    if not parser.parse_args().no_build:
        subprocess.run(["cargo","build","--release","--example","animation_writers"],cwd=ROOT,check=True)
    print(run("ffmpeg","-version").decode().splitlines()[0])
    with tempfile.TemporaryDirectory() as folder:
        suite(Path(folder))
