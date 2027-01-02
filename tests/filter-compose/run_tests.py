"""Generated odd-sized raw planes. No external assets."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_compose"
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
    white = bytes([255])*45
    other = folder/"other"
    other.write_bytes(white)
    assert apply(bytes(45),"wipe",other) == bytes([255,255,0,0,0])*9
    assert apply(bytes(45),"pair",other) == (bytes(5)+bytes([255])*5)*9
    assert apply(white,"fade") == bytes([128])*45
    for layout,count in [("rgb",45),("420",27),("422",33),("444",45)]:
        for depth in range(8,17):
            data = bytes(count*(1 if depth==8 else 2))
            assert len(apply(data,"bars",depth=depth,layout=layout)) == len(data)
    apply(bytes(44),"fade",ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
