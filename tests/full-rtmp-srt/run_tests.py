"""Local FFmpeg publishing and playback with measured media durations."""
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import secrets
import select
import socket
import threading
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "release" / "examples" / "full_rtmp_srt"
FF = ["ffmpeg", "-nostdin", "-v", "error", "-xerror"]


class Relay:
    """Lose just data packet 140 between two local UDP peers."""
    def __init__(self, port):
        self.target = ("127.0.0.1", port)
        self.left, self.right = [socket.socket(socket.AF_INET, socket.SOCK_DGRAM) for _ in range(2)]
        for sock in (self.left, self.right):
            sock.bind(("127.0.0.1", 0))
        self.port = self.left.getsockname()[1]
        self.done = threading.Event()
        self.recovered = False
        self.nak = False
        self.worker = threading.Thread(target=self.forward)
        self.worker.start()

    def forward(self):
        caller = None
        count = 0
        dropped = None
        while not self.done.is_set():
            for sock in select.select([self.left, self.right], [], [], 0.05)[0]:
                data, addr = sock.recvfrom(2048)
                if addr[0] != "127.0.0.1" or len(data) < 16:
                    continue
                if sock is self.left:
                    caller = addr
                if not data[0] & 128:
                    count += 1
                    if count == 140:
                        dropped = data[:4]
                        continue
                    if dropped == data[:4] and data[4] & 4:
                        self.recovered = True
                elif data[:2] == b"\x80\x03":
                    self.nak = True
                if sock is self.left:
                    self.right.sendto(data, self.target)
                elif caller and addr == self.target:
                    self.left.sendto(data, caller)

    def close(self):
        self.done.set()
        self.worker.join()
        self.left.close()
        self.right.close()


def exchange(folder, path, key_bytes, record, extended=False):
    mode = "record" if record else "play"
    srt = key_bytes is not None
    secret = secrets.token_hex(18) if key_bytes else ""
    env = dict(os.environ, OMVA_SRT_PASSWORD=secret,
               OMVA_SRT_ID=str(secrets.randbelow(0x3fffffff)+1),
               OMVA_SRT_COOKIE=str(secrets.randbelow(0xfffffffe)+1))
    options = ["100", str(key_bytes), "800000"] if srt else []
    program = [EXE, "srt-"+mode if srt else mode, "0", path, *options]
    proc = subprocess.Popen(program, env=env, cwd=folder, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    relay = None
    try:
        ready = proc.stdout.readline()
        assert ready.startswith("ready "), ready
        port = int(ready.split()[1])
        if key_bytes == 32:
            relay = Relay(port)
            port = relay.port
        if srt:
            url = f"srt://127.0.0.1:{port}?mode=caller&latency=160000&streamid=demo&pkt_size=1316"
            if key_bytes:
                url += f"&pbkeylen={key_bytes}&passphrase={secret}"
        else:
            url = f"rtmp://127.0.0.1:{port}/live/clip"
        if record:
            out = ["-f", "mpegts", "-muxrate", "800000"] if srt else ["-f", "flv", "-flvflags", "no_duration_filesize"]
            args = ["-re", "-stream_loop", "-1", "-i", "in.mp4", "-t", "66", "-c", "copy", *out, url]
        else:
            # A live SRT receiver chooses when to stop. Leave transport
            # headroom beyond its 64 seconds to observe SHUTDOWN.
            bounds = ["-t", "64"] if srt else []
            args = ["-i", url, *bounds, "-progress", "pipe:1", "-f", "null", "-"]
        start = time.monotonic()
        try:
            r = subprocess.run([*FF, *args], cwd=folder, text=True, capture_output=True, timeout=90)
        except subprocess.TimeoutExpired:
            raise AssertionError("local FFmpeg timeout") from None
        elapsed = time.monotonic()-start
        assert not r.returncode and not r.stderr, r.stderr.replace(secret or "unused", "*")[:900]
        log, _ = proc.communicate(timeout=12)
        assert not proc.returncode, log
        span = int(re.search(r"media_ms (\d+)", log)[1])
        if not extended:
            assert elapsed >= 60 and span >= 60000, log
        if srt:
            assert "latency 160" in log and "missing: 0" in log, log
        else:
            assert "Ended" in log
        if relay:
            assert relay.nak and relay.recovered, log
            field = "recovered" if record else "retransmitted"
            assert re.search(field + r": [1-9]", log), log
        if not record:
            duration = max(map(int, re.findall(r"out_time_us=(\d+)", r.stdout)))
            frames = max(map(int, re.findall(r"frame=(\d+)", r.stdout)))
            if extended:
                assert frames == 125
            else:
                assert duration >= 60000000 and frames >= 1450, (duration, frames)
        print(path, mode, log.strip(), flush=True)
    finally:
        if relay:
            relay.close()
        if proc.poll() is None:
            proc.kill()
            proc.wait()


def trial(folder, key_bytes):
    path = "live.flv" if key_bytes is None else f"live{key_bytes}.ts"
    for record in (True, False):
        exchange(folder, path, key_bytes, record)


def test(folder):
    subprocess.run([*FF, "-f", "lavfi", "-i", "testsrc2=size=320x192:rate=25:duration=5",
                    "-f", "lavfi", "-i", "sine=frequency=440:duration=5:sample_rate=48000",
                    "-c:v", "libx264", "-g", "25", "-bf", "3", "-x264-params", "scenecut=0",
                    "-c:a", "aac", "in.mp4"], cwd=folder, check=True, timeout=40)
    subprocess.run([*FF, "-i", "in.mp4", "-c", "copy", "-output_ts_offset", "16778.25",
                    "-flvflags", "no_duration_filesize", "extended.flv"], cwd=folder, check=True, timeout=20)
    exchange(folder, "extended.flv", None, False, extended=True)
    with ThreadPoolExecutor(max_workers=5) as pool:
        tests = [pool.submit(trial, folder, size) for size in [None, 0, 16, 24, 32]]
        for job in tests:
            job.result()
    clear = (folder/"live0.ts").read_bytes()
    assert len(clear) >= 6000000 and clear[::188] == b"G"*(len(clear)//188)
    for size in [16, 24, 32]:
        encrypted = (folder/f"live{size}.ts").read_bytes()
        assert encrypted[:6000000] == clear[:6000000]


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_rtmp_srt"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(tmp))
