"""Build all fixtures in a private directory."""
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "mxf"
BIN = ROOT/"target"/"release"/"examples"/NAME


def run(*args,ok=True):
    p = subprocess.run(list(map(str,args)),capture_output=True,timeout=30)
    assert (p.returncode==0)==ok,(args,p.stderr[:500])
    return p.stdout


def verify(folder):
    def decode(file,fmt):
        return run("ffmpeg","-v","error","-xerror","-i",file,"-f",fmt,"pipe:1")

    path,back = folder/"input.mxf",folder/"result.mxf"
    for fmt,pattern in [("mxf",b"Op1a"),("mxf_opatom",b"OpAtom")]:
        args = ["ffmpeg","-v","error","-y","-f","lavfi","-i","sine=frequency=400:sample_rate=48000:duration=0.4"]
        if fmt=="mxf":
            args.extend(["-f","lavfi","-i","color=gray:s=320x240:r=25:d=0.4","-map","1:v","-map","0:a","-c:v","mpeg2video"])
        run(*args,"-c:a","pcm_s16le","-f",fmt,path)
        assert run(BIN,"copy",path,back).strip()==pattern
        assert path.read_bytes()==back.read_bytes()
        original = decode(back,"s16le")
        assert any(original)
        run(BIN,"silence-pcm",path,back)
        assert decode(back,"s16le")==bytes(len(original))
        if fmt=="mxf":
            assert decode(path,"rawvideo")==decode(back,"rawvideo")
        data = path.read_bytes()
        for bad in (data[:16],data[:-1],data[:16]+bytes([136])+bytes([255])*8):
            path.write_bytes(bad)
            run(BIN,"copy",path,back,ok=False)

    for op in ("opatom","op1a"):
        for bits in (16,24):
            for channels in (1,2,8):
                prefix = f"0001020304058007a0090a0b{bits:02x}{channels:02x}{int(op=='op1a'):02x}"
                samples = bytes(range(256))*(19200*channels*(bits//8)//256)
                raw = folder/"input.raw"
                raw.write_bytes(samples)
                args = [BIN,op,channels,bits,prefix,raw]
                run(*args,path)
                run(*args,back)
                assert path.read_bytes()==back.read_bytes()
                run(BIN,"copy",path,back)
                assert path.read_bytes()==back.read_bytes()
                assert decode(back,f"s{bits}le")==samples
                raw.write_bytes(samples[:-1])
                run(*args,path,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
