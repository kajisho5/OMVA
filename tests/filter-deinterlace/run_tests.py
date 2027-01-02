"""Generated odd-sized raw planes. No external assets."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_deinterlace"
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
    for layout,count in [("rgb",45),("420",27),("422",33),("444",45)]:
        for depth in range(8,17):
            data = b"".join((i << (depth-8)).to_bytes(1 if depth==8 else 2,"little") for i in range(count))
            assert apply(data,"weave",layout=layout,depth=depth)==data
            assert apply(data,"double",src,src,layout=layout,depth=depth)==data*2
    other = folder/"other"
    other.write_bytes(bytes(45))
    assert apply((bytes([1])*5+bytes([2])*5+bytes([1])*5)*3,"double",other,other)==bytes([1])*45+bytes([2])*45
    apply(bytes(44),"weave",ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
