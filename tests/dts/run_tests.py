"""DTS core, independent DCA encoder, PCM and channel-order checks."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target/release/examples"
FF = ["ffmpeg","-v","error","-nostdin","-xerror","-y"]


def run(*args):
    return subprocess.check_output(args,timeout=30)


def samples(raw):
    return [int.from_bytes(raw[i:i+3], "little", signed=True) for i in range(0,len(raw),3)]


def verify(folder):
    pcm, src, out = folder/"test.pcm",folder/"test.dts",folder/"decoded.pcm"
    results = []
    layouts = [(1,"mono"), (2,"stereo"), (4,"quad(side)"), (5,"5.0(side)"), (6,"5.1(side)")]
    for rate in [8000,11025,12000,16000,22050,24000,32000,44100,48000]:
        for count, layout in layouts:
            # Distinct channel periods expose swaps. Include silence and
            # impulses on both sides of core frame boundaries.
            data = bytearray()
            for i in range(2048):
                for c in range(count):
                    value = 0 if i < 512 else (i*29 % (101+31*c))-50-15*c
                    if i in (1023,1024): value = 420-99*c
                    data.extend(struct.pack("<h",value*50))
            pcm.write_bytes(data)
            bitrate = max(96000,rate*(12 if count < 3 else 28))
            run(*FF, "-f","s16le","-ar",str(rate),"-ch_layout",layout,"-i",pcm,
                "-c:a","dca","-strict","-2","-b:a",str(bitrate),"-f","dts",src)
            run(BIN/"dts_decode",src,out)
            reference = run(*FF,"-f","dts","-i",src,"-f","s24le","-")
            a,b = samples(out.read_bytes()),samples(reference)
            assert len(a) == len(b) == count*2048
            assert not any(a[:512*count])
            diff = [x-y for x,y in zip(a,b)]
            peak = max(map(abs,diff))
            rms = (sum(v*v for v in diff)/len(diff))**.5
            results.append((peak,rms,rate,count))
            assert peak <= 16 and rms <= 4, results[-1]
    print(len(results),"streams. Maximum s24 difference",max(results)[0],
          "and maximum RMS",max(x[1] for x in results))


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example","dts_decode"],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
