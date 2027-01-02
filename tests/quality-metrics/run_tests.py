import hashlib
import pathlib
import subprocess
import zlib

root = pathlib.Path(__file__).resolve().parents[2]
out = subprocess.check_output(["cargo","run","--quiet","--example","quality_metrics"],cwd=root,text=True)
expected = []
for n in (0,1,3,55,56,63,64,65,127,128,255):
    data = bytes(range(n))
    expected.append(f"{n} {hashlib.md5(data).hexdigest()} {zlib.crc32(data):08x} {hashlib.sha256(data).hexdigest()}")
assert out.splitlines() == expected
print("PASS: known signals, malformed input and 11 digest vectors")
