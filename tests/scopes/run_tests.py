import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
image = subprocess.check_output(["cargo","run","--quiet","--example","scopes"],cwd=root)
header = b"P6\n256 256\n255\n"
# The sine has half full-scale amplitude, so -6.0206 dB maps to 236 on [-80,0].
assert image == header + bytes(127*768) + bytes([236])*768 + bytes(128*768)
print("PASS: eight scopes and exact spectrum raster")
