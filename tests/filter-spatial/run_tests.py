"""Generated odd-sized raw planes. No external assets."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_spatial"
BIN = ROOT/"target"/"release"/"examples"/NAME


def verify(folder):
    src, dst = folder/"source",folder/"result"

    def apply(data, *op, layout="rgb", depth=8, ok=True):
        src.write_bytes(data)
        if dst.exists():
            dst.unlink()
        p = subprocess.run([BIN,src,dst,"5","3",str(depth),layout,*op],capture_output=True,timeout=15)
        assert (p.returncode == 0) == ok, (op,p.stderr)
        if ok:
            return dst.read_bytes()
        assert not dst.exists()
    assert apply(bytes(range(45)),"rotate","180") == b"".join(bytes(range(i+14,i-1,-1)) for i in (0,15,30))
    for layout,count in [("rgb",45),("420",27),("422",33),("444",45)]:
        for depth in range(8,17):
            data = ((1<<depth)-1).to_bytes(1 if depth==8 else 2,"little")*count
            for op in [("box",),("nlm",),("rotate","0")]:
                assert apply(data,*op,layout=layout,depth=depth) == data
    apply(bytes(44),"box",ok=False)
    apply(bytes(45),"rotate","inf",ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
