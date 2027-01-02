"""Generated odd-sized raw planes. No external assets."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
NAME = "filter_color"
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
    assert apply(bytes(45),"brightness","0.2") == bytes([51])*45
    assert apply(bytes([64])*45,"gamma","2") == bytes([128])*45
    assert apply(bytes([255])*15+bytes(30),"saturation","0") == bytes([54])*45
    for code in ("hlg","pq"):
        assert apply(bytes(45),code) == bytes(45)
        assert apply(bytes([255])*45,code) == bytes([255])*45
    lut = folder/"invert.cube"
    lut.write_text("LUT_1D_SIZE 2\n1 1 1\n0 0 0\n")
    assert apply(bytes(range(45)),"cube",lut) == bytes(255-i for i in range(45))
    for layout, count in [("420",27),("422",33),("444",45)]:
        for depth in range(8,17):
            raw = (128 << (depth-8)).to_bytes(1 if depth==8 else 2,"little")*count
            assert apply(raw,"contrast","1",layout=layout,depth=depth) == raw
    apply(bytes(45),"gamma","nan",ok=False)
    apply(bytes(44),"contrast","1",ok=False)


if __name__ == "__main__":
    subprocess.run(["cargo","build","--release","--example",NAME],cwd=ROOT,check=True)
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp))
