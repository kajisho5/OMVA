"""Construct VVC access units with the pinned ffmpeg and compare every sample."""
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
DECODER = ROOT / "target" / "release" / "examples" / "vvc_decode"


def run(*args):
    subprocess.run(args, check=True, timeout=90)


def reject(path, message):
    result = subprocess.run([DECODER, "--check", path], capture_output=True, text=True, timeout=10)
    if result.returncode != 1 or message not in result.stderr:
        raise AssertionError(f"Expected {message} for {path}, got {result.returncode} {result.stderr}")


def compare(tmp, title, size, preset, qp, method, frames=1, extra="", deblock=False, sao=False, adaptive=False, depth=10):
    stream = tmp / (title + ".bit")
    oracle = tmp / "oracle.yuv"
    output = tmp / "decoded.yuv"
    options = f"LoopFilterDisable={int(not deblock)}:SAO={int(sao)}:ALF=0:CCALF=0:EDO=0:SEIDecodedPictureHash={method}{extra}"
    if adaptive:
        options = f"SEIDecodedPictureHash={method}{extra}"
    options += f":InternalBitDepth={depth}"
    fmt = "yuv420p" if depth == 8 else "yuv420p10le"
    run("ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", f"testsrc2=s={size}",
        "-frames:v", str(frames), "-c:v", "libvvenc", "-pix_fmt", "yuv420p10le", "-preset", preset,
        "-threads", "1", "-qpa", "0", "-qp", str(qp), "-vvenc-params", options, "-f", "vvc", stream)
    run("ffmpeg", "-v", "error", "-y", "-xerror", "-c:v", "vvc", "-i", stream,
        "-pix_fmt", fmt, "-f", "rawvideo", oracle)
    run(DECODER, stream, output)
    if oracle.stat().st_size == 0 or oracle.read_bytes() != output.read_bytes():
        raise AssertionError(f"{title} differs from ffmpeg")
    if method:
        run(DECODER, "--check", stream)
    else:
        reject(stream, "no decoded picture hash")
    if method == 1 and frames == 1:
        damaged = bytearray(stream.read_bytes())
        damaged[-2] ^= 1
        stream.write_bytes(damaged)
        reject(stream, "picture 0, plane Cr")
    print(f"{title} exact, {output.stat().st_size} bytes")
    return stream, oracle


def random_access(tmp):
    stream, oracle = compare(tmp, "open-gop", "128x128", "faster", 32, 1, 70,
                             ":IntraPeriod=32:DecodingRefreshType=1:ReWriteParamSets=1", adaptive=True)
    data = stream.read_bytes()
    nals = [(m.start(), data[m.end()+1] >> 3) for m in re.finditer(rb"\x00\x00\x00?\x01", data)]
    start = max(pos for pos, kind in nals if kind == 15)
    if not start or not any(pos > start and kind == 9 for pos, kind in nals):
        raise AssertionError("expected repeated parameter sets and a CRA picture")
    suffix = tmp / "cra.bit"
    suffix.write_bytes(data[start:])
    output = tmp / "cra.yuv"
    run(DECODER, suffix, output)
    run(DECODER, "--check", suffix)
    if output.read_bytes() != oracle.read_bytes()[-7*128*128*3:]:
        raise AssertionError("incorrect output starting at CRA")
    print("CRA exact, seven output pictures")


def main():
    subprocess.run(["cargo", "build", "--release", "--example", "vvc_decode"], check=True, cwd=ROOT)
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        compare(tmp, "block-copy", "128x128", "faster", 32, 1)
        compare(tmp, "reference-lines", "128x128", "fast", 32, 2)
        compare(tmp, "matrix", "256x192", "medium", 19, 3)
        compare(tmp, "vertical-strips", "128x128", "slow", 37, 1)
        compare(tmp, "partial-ctu", "192x136", "fast", 19, 0)
        compare(tmp, "cropped", "194x138", "faster", 32, 1, 2, adaptive=True)
        compare(tmp, "cropped-eight", "194x138", "faster", 32, 1, 2, adaptive=True, depth=8)
        compare(tmp, "eight", "256x192", "medium", 24, 1, 9, adaptive=True, depth=8)
        compare(tmp, "inter", "128x128", "fast", 32, 1, 6,
                ":DMVR=0:BDOF=0:Affine=0:SbTMVP=0:CIIP=0:Geo=0")
        compare(tmp, "refinement", "128x128", "medium", 32, 1, 6, ":Affine=0:SbTMVP=0:CIIP=0:Geo=0")
        compare(tmp, "combined", "128x128", "fast", 32, 1, 6, ":Affine=0:SbTMVP=0")
        compare(tmp, "temporal", "128x128", "medium", 32, 1, 6, ":Affine=0:CIIP=0:Geo=0")
        compare(tmp, "affine", "128x128", "medium", 32, 1, 6)
        compare(tmp, "implicit-ibc", "256x192", "medium", 32, 1, 17)
        compare(tmp, "deblock", "256x192", "medium", 32, 1, 5, deblock=True)
        compare(tmp, "sao", "256x192", "medium", 32, 1, 5, sao=True)
        compare(tmp, "wavefront", "512x384", "fast", 32, 1, 4, ":WaveFrontSynchro=1", adaptive=True)
        compare(tmp, "tiles", "512x384", "fast", 32, 1, 4, ":Tiles=2x2:Level=4.1", adaptive=True)
        compare(tmp, "tiles-wavefront", "512x384", "fast", 32, 1, 4,
                ":Tiles=2x2:Level=4.1:WaveFrontSynchro=1", adaptive=True)
        compare(tmp, "adaptive", "256x192", "medium", 32, 1, 5, adaptive=True)
        random_access(tmp)
        compare(tmp, "combined-filters", "256x192", "fast", 32, 1, 10, deblock=True, sao=True)


if __name__ == "__main__":
    main()
