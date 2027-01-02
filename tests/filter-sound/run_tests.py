"""Synthetic interleaved floating point tests."""
import math
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_sound"
BIN = ROOT/"target"/"release"/"examples"/NAME


def verify(folder):
    src, dst = folder/"input",folder/"output"

    def apply(values,*args,rate=48000,ch=1,ok=True,raw=False):
        src.write_bytes(struct.pack(f"<{len(values)}d",*values))
        if dst.exists():
            dst.unlink()
        p = subprocess.run([BIN,src,dst,str(rate),str(ch),*map(str,args)],capture_output=True,timeout=30)
        assert (p.returncode==0)==ok,(args,p.stderr)
        if ok:
            data = dst.read_bytes()
            return data if raw else list(struct.unpack(f"<{len(data)//8}d",data))
        assert not dst.exists()
    for rate in (8000,44100,192000):
        for n in range(1,9):
            data = list(range(n*3))
            assert apply(data,"split-join",rate=rate,ch=n)==data
            assert apply([1]*n*3,"fade",rate=rate,ch=n)==[0]*n+[0.5]*n+[1]*n
    assert apply([1,0,0,5,0,0],"stereo",ch=6)==[1,0]
    assert abs(apply([1]*1000,"low")[-1]-1)<1e-10
    apply([math.nan],"fade",ok=False)
    apply([1],"fade",ch=2,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
