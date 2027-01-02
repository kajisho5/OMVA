"""Generated PCM and Ogg framing for ffmpeg interoperability (RFCs 3533, 7845)."""
import math
from pathlib import Path
import struct
import subprocess
import tempfile


def page(data, flags, end, index):
    segments = bytes([255]) * (len(data)//255) + bytes([len(data)%255])
    header = struct.pack('<4sBBQIIIB', b'OggS', 0, flags, end, 1, index, 0, len(segments))
    buf = bytearray(header + segments + data)
    crc = 0
    for value in buf:
        crc ^= value << 24
        for _ in range(8):
            crc = ((crc << 1) ^ (0x04c11db7 if crc >> 31 else 0)) & 0xffffffff
    struct.pack_into('<I', buf, 22, crc)
    return buf


def ogg(bits, rate):
    head = b'OpusHead' + struct.pack('<BBHIhB', 1, 1, 0, rate, 0, 0)
    pages = [page(head, 2, 0, 0), page(b'OpusTags' + bytes(8), 0, 0, 1)]
    offset = 0
    while offset < len(bits):
        size, = struct.unpack_from('>I', bits, offset)
        packet = bits[offset+8:offset+8+size]
        assert len(packet) == size and 2 < size <= 1276
        offset += 8 + size
        pages.append(page(packet, 4 if offset == len(bits) else 0, 960*(len(pages)-1), len(pages)))
    return b''.join(pages)


ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / 'target' / 'release' / 'examples'


def run(*cmd):
    return subprocess.run(cmd, cwd=ROOT, check=True, timeout=100, stdout=subprocess.PIPE).stdout


def unpack(data):
    return [x for x, in struct.iter_unpack('<h', data)]


def compare(d, bits, rate, name, signal=None):
    stream = d/'test.ogg'
    stream.write_bytes(ogg(bits, rate))
    samples = unpack((d/'out.pcm').read_bytes())
    assert samples[::2] == samples[1::2]
    a = samples[::2]
    # The two §4.2.9 resamplers have different phase responses.
    b = unpack(run('ffmpeg', '-v', 'error', '-xerror', '-c:a', 'libopus', '-i', stream,
                   '-af', 'asetpts=N/SR/TB', '-f', 's16le', '-'))
    assert len(a) == len(b) and len(a) > 0
    if signal is not None:
        assert len(a) == len(signal)*48000//rate
    if name == 'silence':
        assert max(map(abs, a+b)) <= 2
        return
    error = sum((x-y)**2 for x, y in zip(a, b))
    energy = sum(x*x for x in b)
    assert energy > 0 and error < 0.01*energy, (name, rate, error, energy)
    if signal is not None:
        delay = {8000: 32, 12000: 37, 16000: 37}[rate]
        for output in (a, b):
            aligned = output[delay::48000//rate]
            assert sum((x-y)**2 for x,y in zip(aligned, signal)) < 0.01*sum(x*x for x in signal)
    print(rate, name, len(a), 'samples, SNR', round(10*math.log10(energy/max(error, 1)), 2))


def check(d, rate):
    raw, bits, out = d/'in.pcm', d/'test.bit', d/'out.pcm'
    for name, frequency in [('silence', 0), ('tone', 432), ('sweep', 160)]:
        samples = [round(15000*math.sin(2*math.pi*(frequency*t+(480*t*t if name=='sweep' else 0))))
                   for t in (n/rate for n in range(rate))]
        raw.write_bytes(struct.pack(f'<{rate}h', *samples))
        bits.unlink(missing_ok=True)
        out.unlink(missing_ok=True)
        run(BIN/'opus_encode', str(rate), raw, bits)
        run(BIN/'opus_decode', bits, out)
        compare(d, bits.read_bytes(), rate, name, samples)
    packets = run('ffmpeg', '-v', 'error', '-xerror', '-f', 's16le', '-ar', str(rate), '-i', raw,
                  '-c:a', 'libopus', '-application', 'voip', '-frame_duration', '20',
                  '-b:a', '12k', '-vbr', 'off', '-map', '0:a', '-f', 'data', '-')
    assert len(packets)%30 == 0
    frames = [packets[i:i+30] for i in range(0, len(packets), 30)]
    bits.write_bytes(b''.join(struct.pack('>I', 30)+p for p in frames))
    out.unlink()
    run(BIN/'opus_decode', '--packets', bits, out)
    compare(d, b''.join(struct.pack('>II', 30, 0)+p for p in frames), rate, 'ffmpeg')


if __name__ == '__main__':
    run('cargo', 'build', '--release', '--example', 'opus_encode', '--example', 'opus_decode')
    with tempfile.TemporaryDirectory() as tmp:
        # Table 56, reset CELT silence and a 20 ms mono duration.
        packet = bytes([31 << 3, 255, 254])
        bits = Path(tmp)/'silence.bit'
        pcm = Path(tmp)/'silence.pcm'
        bits.write_bytes(struct.pack('>II', len(packet), 1 << 24)+packet)
        run(BIN/'opus_decode', bits, pcm)
        assert pcm.read_bytes() == bytes(960*4)
        failures = []
        for rate in (8000, 12000, 16000):
            try:
                check(Path(tmp), rate)
            except AssertionError as exc:
                failures.append((rate, str(exc)))
        if failures:
            raise AssertionError(failures)
