"""Theora I, sections 5-7 and Appendix A. Generate all media here."""
import argparse
from pathlib import Path
import os
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / os.environ.get("CARGO_TARGET_DIR","target") / "release/examples" / (
    "theora_full.exe" if os.name == "nt" else "theora_full")


def run(*args):
    p = subprocess.run(args,capture_output=True,timeout=90)
    assert p.returncode == 0, (args,p.stderr[-600:])
    return p.stdout


def page(seq, flags, granule, packets, serial=1):
    lace = b"".join(bytes([255])*(len(p)//255)+bytes([len(p)%255]) for p in packets)
    a = bytearray(struct.pack("<4sBBQIIIB",b"OggS",0,flags,granule,serial,seq,0,len(lace)))
    a.extend(lace+b"".join(packets))
    v = 0
    for x in a:
        v ^= x << 24
        for _ in range(8):
            v = ((v<<1) ^ (0x04c11db7 if v>>31 else 0)) & 0xffffffff
    a[22:26] = struct.pack("<I",v)
    return bytes(a)


def signal(pf,serial=1,revision=1):
    # A 14x14 crop at (1,1) touches all eight chroma samples on
    # a subsampled axis. One macroblock, filter disabled, zero residual.
    ident = (b"\x80theora\x03\x02"+bytes([revision])+struct.pack(">HH",1,1)
             +bytes.fromhex("00000e00000e0101")+struct.pack(">II",30,1)
             +bytes.fromhex("00000100000100000000")+struct.pack(">H",(6<<5)|(pf<<3)))
    comment = b"\x81theora"+bytes(8)
    # One base matrix and one range reused for all six sets (§6.4).
    # A one-leaf tree for EOB-one needs no bits per block.
    bits = "000"+("0000"+"1"*64)*2+"0"*9+"00000001"*64+"111110"+"0"*8+"100000"*80
    setup = b"\x82theora"+int(bits+"0"*(-len(bits)%8),2).to_bytes((len(bits)+7)//8,"big")
    first = page(0,2,0,[ident],serial)
    tables = page(1,0,0,[comment,setup,b"\x83theora"],serial)
    # One intra at qi=0 and two zero-byte repeats (§7.11).
    frames = page(2,4,64*revision+2,[bytes(4),b"",b""],serial)
    return first,tables,frames


def known(folder):
    a,b,c = [signal(pf,i+1,int(i!=0)) for i,pf in enumerate([0,2,3])]
    file = folder/"signal.ogv"
    raw = folder/"out.yuv"
    file.write_bytes(a[0]+b[0]+a[1]+b[1]+a[2]+b[2]+b"".join(c))
    report = run(EXE,"decode",file,raw).decode().splitlines()
    assert [s.split()[8:11] for s in report if s.startswith("stream")] == [
        ["0","8","8"],["2","8","14"],["3","14","14"]]
    assert [int(s.split()[3]) for s in report if s.startswith("frame")] == [0,1,2,64,65,66,64,65,66]
    # Intra prediction is exactly 128. Every DC predictor and AC is 0.
    assert raw.read_bytes() == bytes([128])*(3*(3*14*14+2*(64+112+196)))
    print("ok 9 neutral frames, grouping, chaining, both granule origins, odd crop and repeats")


def damage(folder):
    a,b,c = signal(0)
    good = a+b+c
    cases = {good[:i] for i in range(len(good))}
    # Corrupt the video payload behind a *valid* page CRC. All the
    # first-frame packets below use non-zero intra reserved bits.
    for i in range(2048):
        packet = bytes([i%64,0x10+(i//64)%16,i>>8,i&255])
        cases.add(a+b+page(2,4,64,[packet]))
    for i in range(len(good)):
        data = bytearray(good)
        data[i] ^= 1 << (i%8)
        cases.add(bytes(data))
    for i in range(1,128):
        cases.add(a+b+page(2,4,64+i,[bytes(4)]))
    for packet in [b"",b"\x40",bytes(1),bytes(2),bytes(3)]:
        cases.add(a+b+page(2,4,64,[packet]))
    batch = folder/"bad"
    batch.write_bytes(b"".join(struct.pack("<I",len(x))+x for x in sorted(cases)))
    assert int(run(EXE,"reject",batch)) == len(cases)
    print("ok rejected",len(cases),"distinct malformed inputs")


def compare(folder):
    for fmt in ("yuv420p","yuv422p","yuv444p"):
        for q in (2,9):
            name = fmt+str(q)
            file = folder/(name+".ogv")
            raw = folder/(name+".yuv")
            run("ffmpeg","-nostdin","-v","error","-f","lavfi","-i",
                "testsrc2=size=190x126:rate=25,format="+fmt,"-frames:v","24",
                "-g","9","-c:v","libtheora","-q:v",str(q),file)
            ref = run("ffmpeg","-nostdin","-v","error","-xerror","-i",file,
                      "-fps_mode","passthrough","-f","rawvideo","-")
            meta = run(EXE,"decode",file,raw).decode().splitlines()
            assert len(meta) == 25
            size = 190*126*dict(yuv420p=3,yuv422p=4,yuv444p=6)[fmt]//2
            data = raw.read_bytes()
            assert len(data) == size*24
            at = 0
            for i,line in enumerate(meta[1:]):
                if line.endswith(" 1"):
                    assert i and data[(i-1)*size:i*size] == data[i*size:(i+1)*size]
                else:
                    assert data[i*size:(i+1)*size] == ref[at:at+size], (name,i)
                    at += size
            assert at == len(ref)
            print("ok",name,len(data),"bytes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--no-build",action="store_true")
    if not parser.parse_args().no_build:
        subprocess.run(["cargo","build","--release","--example","theora_full"],cwd=ROOT,check=True)
    print(run("ffmpeg","-version").decode().splitlines()[0])
    with tempfile.TemporaryDirectory() as td:
        known(Path(td))
        damage(Path(td))
        compare(Path(td))
