import pathlib
import subprocess

root = pathlib.Path(__file__).resolve().parents[2]
subprocess.run(["cargo","run","--quiet","--example","media_checks"],cwd=root,check=True)
