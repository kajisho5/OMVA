"""Synthetic interleaved floating point tests."""
import math
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_stretch"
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
    for rate in (8000,192000):
        for ch in range(1,9):
            assert apply([0.125]*ch,"gain",0.5,ch=ch,rate=rate)==[0.5]*ch
    data = [math.sin(math.tau*400*i/8000) for i in range(3200)]
    for op,factor,length,hz in [("tempo",2,1600,400),("tempo",0.8,4000,400),("pitch",1.5,3200,600),("pitch",0.5,3200,200)]:
        result = apply(data,op,factor,rate=8000)
        assert len(result)==length
        count = sum(x<=0<y for x,y in zip(result,result[1:]))
        assert abs(count-hz*length/8000)<=2,(op,count)
    apply([0],"tempo",2,ok=False)
    apply(data,"pitch",math.nan,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
