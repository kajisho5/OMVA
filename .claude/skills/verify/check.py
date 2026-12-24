#!/usr/bin/env python3
"""Run the acceptance tests of the components in a fresh clone on Linux.

    python3 .claude/skills/verify/check.py              every component
    python3 .claude/skills/verify/check.py black cut    only these

Builds the release binaries, gets the ffmpeg version that CI uses, writes the
media files that are not in the repository, and runs tests/<component>/run_tests.py.
The exit code is 1 if a check fails that the regenerated media does not explain.
"""
import glob
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
CACHE = os.environ.get("OMVA_VERIFY_CACHE", os.path.expanduser("~/.cache/omva-verify"))
# CI has these. One compares three systems, one needs macOS, and versus, the
# comparison with ffmpeg, takes four minutes and is a step of its own.
ELSEWHERE = {"systems", "apple", "versus"}
# Keep these three as in .github/actions/ffmpeg/action.yml.
FFMPEG = "n9.1-7-gb19b76de55"
ARCHIVE = f"https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-11-30-12-45/ffmpeg-{FFMPEG}-linux64-gpl-9.1.tar.xz"
CHECKSUM = "1baa4ab43583a6c9882e7c7e61ed3bf16f8f09254c9a4265d616c30fe1fdf173"

# These compare a report with that of the original sample.mp4, which is not in
# the repository. A regenerated file has another size and other bit rates.
NEED_ORIGINAL = {
    "golden: sample.mp4 as json", "golden: sample.mp4 as xml", "golden: sample.mp4 as csv",
    "off-unset: stdout unchanged",
}
# The three files that docs/conformance-fixtures.md §5 calls impossible to
# regenerate. These have the same mismatch, not the same bytes.
SINE = ["-f", "lavfi", "-i", "sine=frequency=440:duration=3"]
STAND_INS = {
    "diff-res.mp4": ["-f", "lavfi", "-i", "testsrc2=duration=3:size=320x240:rate=30", *SINE,
                     "-pix_fmt", "yuv420p", "-c:v", "libx264", "-c:a", "aac"],
    "diff-codec.mp4": ["-f", "lavfi", "-i", "testsrc2=duration=3:size=640x480:rate=30", *SINE,
                       "-pix_fmt", "yuv420p", "-c:v", "mpeg4", "-c:a", "aac"],
    "diff-rate.mp4": ["-t", "3", "-i", "../cut/cut-src.mp4", *SINE, "-map", "0:v", "-map", "1:a",
                      "-c:v", "copy", "-c:a", "aac", "-ar", "48000"],
}


def get_ffmpeg():
    media, archive = os.path.join(CACHE, "media"), os.path.join(CACHE, "ffmpeg.tar.xz")
    program = os.path.join(media, "bin", "ffmpeg")
    if not os.path.exists(program) or FFMPEG not in subprocess.run([program, "-version"], capture_output=True, text=True).stdout:
        shutil.rmtree(media, ignore_errors=True)  # another version
        os.makedirs(media)
        subprocess.run(["curl", "-sSfL", "-o", archive, ARCHIVE], check=True)
        with open(archive, "rb") as f:
            if hashlib.sha256(f.read()).hexdigest() != CHECKSUM:
                sys.exit(f"{ARCHIVE} is not the file that was expected")
        subprocess.run(["tar", "-xJf", archive, "-C", media, "--strip-components=1"], check=True)
        os.remove(archive)
    os.environ["PATH"] = os.path.join(media, "bin") + os.pathsep + os.environ["PATH"]


def write_media():
    join = os.path.join(ROOT, "tests", "join")
    written = ["no-audio.mp4", "seg-a.mp4", "seg-b.mp4"]  # OMVA's own cut writes the last two

    def lacking(names):
        return [name for name in names if not os.path.exists(os.path.join(join, name))]

    if not lacking([*written, *STAND_INS]):
        return
    # It ends with 1 because the checksums are those of another encoder.
    result = subprocess.run(["bash", "tests/fixtures-regen.sh", ROOT, "/nonexistent"], cwd=ROOT,
                            env={**os.environ, "OMVA_REPO": ROOT}, capture_output=True, text=True)
    missing = [line for line in result.stdout.splitlines() if line.startswith("[NG]") and "SHA-256" not in line]
    if missing or lacking(written):
        sys.exit("The media could not be written:\n" + result.stdout + result.stderr)
    for name, arguments in STAND_INS.items():
        subprocess.run(["ffmpeg", "-y", "-v", "error", *arguments, name], cwd=join, check=True)


def only_the_file_differs():
    """Whether probe's reports on sample.mp4 differ in the size and the bit rates only."""
    golden, report = {}, {}
    for notation in ("json", "xml", "csv"):
        with open(os.path.join(ROOT, "tests", "samples", f"probe-sample.mp4.{notation}"), encoding="utf-8") as f:
            golden[notation] = f.read().strip()
        command = [os.path.join("target", "release", "probe"), "--format", notation, "tests/samples/sample.mp4"]
        report[notation] = subprocess.run(command, cwd=ROOT, capture_output=True, text=True).stdout.strip()
    old, new = (re.findall(r'"(?:size|bit_rate)":\s*"?(\d+)', text["json"]) for text in (golden, report))
    numbers = dict(zip(old, new))
    return len(old) == len(new) and all(
        re.sub(r"\b\d+\b", lambda match: numbers.get(match[0], match[0]), golden[notation]) == report[notation]
        for notation in golden)


def run(component):
    """Run one script. Returns what failed, and what the media explains."""
    result = subprocess.run([sys.executable, f"tests/{component}/run_tests.py"], cwd=ROOT,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=600)
    if result.returncode == 0:
        return [], []
    failed = re.findall(r"^\[?FAIL\]?\s+(.*)$", result.stdout, re.M)
    if not failed:
        return ["the script ended early: " + result.stdout[-300:]], []
    explained = [line for line in failed if any(line.startswith(name) for name in NEED_ORIGINAL)]
    return [line for line in failed if line not in explained], explained


def main():
    everything = {path.split(os.sep)[-2] for path in glob.glob(os.path.join(ROOT, "tests", "*", "run_tests.py"))}
    everything = sorted(everything - ELSEWHERE)
    components = sys.argv[1:] or everything
    unknown = set(components) - set(everything)
    if unknown:
        sys.exit(f"No tests for {', '.join(sorted(unknown))}. There are tests for {', '.join(everything)}.")
    os.environ.pop("CARGO_TARGET_DIR", None)  # the tests look in target/
    subprocess.run(["cargo", "build", "--release", "--quiet"], cwd=ROOT, check=True)
    get_ffmpeg()
    write_media()
    bad = 0
    for component in components:
        start = time.monotonic()
        failed, explained = run(component)
        if explained and not only_the_file_differs():
            failed, explained = failed + explained, []
        note = f" ({len(explained)} need the original sample.mp4)" if explained else ""
        print(f"{'NG' if failed else 'ok'}  {component:11}{time.monotonic() - start:6.1f} s{note}", flush=True)
        for line in failed[:10]:
            print("      " + line[:300])
        if len(failed) > 10:
            print(f"      and {len(failed) - 10} more")
        bad += bool(failed)
    print(f"{len(components) - bad} of {len(components)} components passed")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
