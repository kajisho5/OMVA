"""Synthetic interleaved floating point tests."""
import math
from pathlib import Path
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_resample"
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
    for n in range(1,9):
        data = [i/10 for i in range(n)]*12
        assert apply(data,48000,ch=n)==data
        x = apply(data,192000,ch=n,rate=8000)
        assert len(x)==24*len(data)
        assert max(abs(v-data[i%n]) for i,v in enumerate(x))<1e-11
    assert struct.unpack("<4i",apply([-1,0,0.5,1],"pcm",16,raw=True))==(-32768,0,16384,32767)
    assert apply([0]*400,"dither",16,raw=True)==apply([0]*400,"dither",16,raw=True)
    apply([1],7999,ok=False)
    apply([1],"pcm",33,ok=False)
    apply([math.nan],44100,ok=False)

    def measure(rate,target,hz):
        data = [math.sin(2*math.pi*hz*i/rate) for i in range(rate//8)]
        y = apply(data,target,rate=rate)
        margin = target//50
        valid = range(margin,len(y)-margin)
        ref = [math.sin(2*math.pi*hz*i/target) if 2*hz<target else 0 for i in valid]
        return math.sqrt(2*sum((y[i]-v)**2 for i,v in zip(valid,ref))/len(valid))

    for rate,target in [(48000,16000),(48000,44100),(44100,48000),(192000,8000)]:
        edge = min(rate,target)/2
        err = max(measure(rate,target,round(edge*k/100)) for k in [1,10,25,50,75,88])
        print(rate,target,"passband relative RMS error",err)
        assert err<2e-5
        if target<rate:
            alias = max(measure(rate,target,round(edge+(rate/2-edge)*k/100)) for k in [1,5,25,50,90])
            print(rate,target,"alias dBFS",20*math.log10(max(1e-20,alias)))
            assert alias<1e-5


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
