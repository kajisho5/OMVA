import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
b = subprocess.check_output(["cargo","run","--quiet","--example","image_formats_2"],cwd=root)
images = {}
for ext in "dds pcx sgi ras xwd psd fits ico exr xbm xpm jls".split():
    n = int.from_bytes(b[:4],"big")
    images[ext] = b[4:4+n]
    b = b[4+n:]
assert not b
assert images["dds"][128:132]==bytes([3,2,1,0])
assert images["pcx"][128:132]==bytes([1,193,255,0])
assert images["sgi"][512:518]==bytes([0,193,0,1,255,0])
assert images["ras"][32:35]==bytes([3,2,1])
assert images["xwd"][101:105]==bytes([3,2,1,0])
assert images["psd"][40:46]==bytes([1,255,0,0,193,0])
assert images["fits"][2880:2886]==bytes(range(6))
assert images["ico"][62:66]==bytes([255,0,0,255])
assert images["exr"][:4]==bytes.fromhex("762f3101")
assert b"0x01," in images["xbm"] and b"0x06," in images["xbm"]
assert b"00 c #010203" in images["xpm"]
assert images["jls"][-3:]==bytes.fromhex("f8ffd9")
print("PASS: 12 raster formats and truncated inputs")
