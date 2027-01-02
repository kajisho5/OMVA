import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
subprocess.run(["cargo","run","--quiet","--example","text_shaping"],cwd=root,check=True)
