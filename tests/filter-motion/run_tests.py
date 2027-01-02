"""Generated odd-sized raw planes. No external assets."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_motion"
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
    other = folder/"other"
    for layout,count in [("rgb",45),("420",27),("422",33),("444",45)]:
        for depth in range(8,17):
            size = 1 if depth==8 else 2
            other.write_bytes(((1<<depth)-1).to_bytes(size,"little")*count)
            for op in ("blend","motion"):
                assert apply(bytes(count*size),op,other,layout=layout,depth=depth)==(1<<(depth-1)).to_bytes(size,"little")*count
    other.write_bytes(bytes([0,0,0,200,0])*9)
    assert apply(bytes([0,200,0,0,0])*9,"motion",other)==bytes([0,0,200,0,0])*9
    apply(bytes(44),"motion",other,ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
