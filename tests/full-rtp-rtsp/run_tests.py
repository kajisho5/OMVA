"""Full duplex-direction interoperability tests, strictly IPv4 loopback."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import secrets
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
SERVER = ROOT / "target" / "release" / "examples" / "full_rtp_rtsp"


def signals(folder):
    common = ["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i"]
    sound = ["-f", "lavfi", "-i", "sine=frequency=500:sample_rate=48000:duration=5"]
    subprocess.run([*common, "testsrc2=size=320x192:rate=25:duration=5", *sound,
                    "-c:v", "libx264", "-g", "25", "-bf", "3", "-x264-params", "scenecut=0",
                    "-c:a", "aac", "avc.mp4"], cwd=folder, check=True, timeout=45)
    subprocess.run([*common, "testsrc2=size=192x128:rate=15:duration=5", *sound,
                    "-c:v", "libx265", "-x265-params", "pools=1:frame-threads=1:log-level=error",
                    "-preset", "ultrafast", "-g", "15", "-bf", "0", "-c:a", "libopus", "hevc.mkv"],
                   cwd=folder, check=True, timeout=45)


def session(folder, path, source, mode, protocol, auth, labels):
    secret = secrets.token_hex(12)
    env = dict(os.environ, OMVA_USER="unit", OMVA_PASSWORD=secret,
               OMVA_SESSION_ID=secrets.token_hex(8), OMVA_NONCE=secrets.token_hex(16))
    ts = mode == "record-ts"
    server = subprocess.Popen([SERVER, mode, "0", path, "66" if ts else auth], env=env, cwd=folder,
                              text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try:
        ready = server.stdout.readline()
        assert ready.startswith("ready "), ready
        port = int(ready.split()[1])
        url = f"rtsp://unit:{secret}@127.0.0.1:{port}/demo"
        cmd = ["ffmpeg", "-nostdin", "-hide_banner", "-v", "error", "-xerror"]
        if mode == "play":
            cmd += ["-rtsp_transport", protocol, "-i", url, "-map", "0", "-t", "63",
                    "-progress", "pipe:1", "-f", "null", "-"]
        else:
            cmd += ["-re", "-stream_loop", "-1", "-i", source, "-map", "0", "-t",
                    "67" if ts else "66", "-c", "copy"]
            if ts:
                cmd += ["-f", "rtp_mpegts", f"rtp://127.0.0.1:{port}?pkt_size=1328"]
            else:
                cmd += ["-rtsp_transport", protocol, "-f", "rtsp", url]
        start = time.monotonic()
        try:
            result = subprocess.run(cmd, cwd=folder, capture_output=True, text=True, timeout=90)
        except subprocess.TimeoutExpired:
            raise AssertionError("local FFmpeg timeout") from None
        elapsed = time.monotonic()-start
        assert not result.returncode and not result.stderr, result.stderr.replace(secret, "*")[:1024]
        report, _ = server.communicate(timeout=8)
        assert server.returncode == 0, report
        duration = int(re.search(r"media_us (\d+)", report)[1])
        assert elapsed >= 60 and duration >= 60000000, (elapsed, report)
        assert not re.search(r"(missing|discarded): [1-9]", report), report
        if mode == "play":
            assert "Playing" in report
            assert max(map(int, re.findall(r"out_time_us=(\d+)", result.stdout))) >= 60000000
            assert max(map(int, re.findall(r"frame=(\d+)", result.stdout))) >= 850
        if not ts:
            for label in labels:
                row = next(line for line in report.splitlines() if line.startswith(label + " "))
                assert protocol.title() in row and int(row.split(")) ")[1].split()[0]) > 500, row
        print(path, mode, protocol, duration, "microseconds", flush=True)
    finally:
        if server.poll() is None:
            server.kill()
            server.wait()


def exchange(folder, source, protocol, auth, labels):
    path = labels[0] + protocol + ".rtp"
    session(folder, path, source, "record-ts" if labels[0] == "Ts" else "record", protocol, auth, labels)
    session(folder, path, source, "play", protocol, auth, labels)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_rtp_rtsp"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as folder, ThreadPoolExecutor(max_workers=5) as pool:
        signals(folder)
        jobs = [pool.submit(exchange, folder, source, proto, scheme, labels)
                for source, labels in [("avc.mp4", ["Avc", "Aac"]), ("hevc.mkv", ["Hevc", "Opus"])]
                for proto, scheme in [("tcp", "digest"), ("udp", "basic")]]
        jobs.append(pool.submit(exchange, folder, "avc.mp4", "tcp", "digest", ["Ts"]))
        for task in jobs:
            task.result()
