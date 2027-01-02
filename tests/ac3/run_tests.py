"""Cross-decode generated AC-3 and E-AC-3 elementary streams."""
from pathlib import Path
from tempfile import TemporaryDirectory
import json
import math
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT/'target'/'release'/'examples'
FF = ['ffmpeg', '-v', 'error', '-xerror', '-y']


def run(*cmd):
    subprocess.run(cmd, cwd=ROOT, check=True, timeout=110)


def pcm(path):
    return [x for x, in struct.iter_unpack('<h', path.read_bytes())]


def verify(d, stream, own):
    out = d/'out.pcm'
    out.unlink(missing_ok=True)
    run(BIN/'ac3_decode', stream, out)
    run(*FF, '-i', stream, '-f', 's16le', d/'ff.pcm')
    a, b = pcm(out), pcm(d/'ff.pcm')
    assert a and len(a) == len(b)
    error = [abs(x-y) for x, y in zip(a,b)]
    # Table 6.33 has five decimal places. §6.3.4 also permits independent
    # random sequences for zero-bit mantissas when the encoder enables dither.
    if own:
        assert max(error) <= 1, max(error)
    else:
        assert max(error) <= 160 and sum(v*v for v in error) < 25*len(a), max(error)
    return a


def extension(d, first, last, attenuation):
    # One-block mono frame, explicit twelve-bin bands, no dither.
    # The blend offset suppresses noise in every band in these cases.
    fields = []

    def put(value, width):
        assert value >> width == 0
        fields.append(f'{value:0{width}b}')

    put(0x0b77, 16)
    put(191, 16)  # 192 words
    put(2, 8)     # 48 kHz, mono
    put(16, 5)
    put(31, 5)
    put(0, 5)
    put(0, 4)
    put(1, 1)     # explicit dither flag
    put(0, 4)
    put(int(attenuation is not None), 1)
    put(1, 2)     # D15
    put(0, 1)
    put(1023, 10)
    if attenuation is not None:
        put(1, 1)
        put(attenuation, 5)
    put(0, 2)
    put(1, 1)     # spectral extension
    put(0, 2)
    put(first-2, 3)
    put([5,6,7,9].index(last), 3)
    put(1, 1)
    put(0, last-first-1)
    put(31, 5)
    put(0, 2)
    for _ in range(first, last):
        put(4, 4)
        put(0, 2)
    put(4, 4)
    for _ in range((24+12*first)//3):
        put(62, 7)  # unchanged exponents
    put(0, 3)
    for i in range(25+12*first):
        put(16000 if i in (25,28,37,48) else 0, 16)
    raw = int(''.join(fields).ljust(382*8, '0'), 2).to_bytes(382, 'big')
    crc = 0
    for byte in raw[2:]:
        crc ^= byte << 8
        for _ in range(8):
            crc = ((crc << 1) ^ (0x8005 if crc & 32768 else 0)) & 65535
    stream = d/'extension.eac3'
    stream.write_bytes((raw + struct.pack('>H', crc))*6)
    samples = verify(d, stream, True)
    assert len(samples) == 1536 and max(map(abs, samples)) > 10000


def external(d, rate, count, codec):
    src = '|'.join(f'0.12*sin(2*PI*{i*113}*t)+0.012*sin(2*PI*{i*2381}*t)'
                   for i in range(1,count+1))
    stream = d/('test.'+codec)
    run(*FF, '-f', 'lavfi', '-i', f'aevalsrc={src}:s={rate}:d=0.32',
        '-b:a', '448k', '-c:a', codec, stream)
    verify(d, stream, False)


def internal(d, rate, count):
    samples = [round(12000*math.sin(2*math.pi*(60 if c==3 else 113*(c+1))*n/rate))
               for n in range(6*1536) for c in range(count)]
    src = d/'in.pcm'
    src.write_bytes(struct.pack(f'<{len(samples)}h', *samples))
    stream = d/'own.ac3'
    stream.unlink(missing_ok=True)
    run(BIN/'ac3_encode', str(rate), str(count), '448' if count==6 else '192', src, stream)
    decoded = verify(d, stream, True)
    assert len(samples) == len(decoded)
    for c in range(count):
        pairs = zip(decoded[256*count+c::count], samples[c::count])
        assert sum((a-b)**2 for a,b in pairs) < 250**2*(6*1536-256)


def program(name, *args, fails=None):
    r = subprocess.run([ROOT/'target'/'release'/name, *args], capture_output=True, text=True, timeout=60)
    if fails:
        code = json.loads(r.stderr)['error']['code']
        assert (r.returncode, code) == (1, fails), (name, args, r.stderr)
        return None
    assert r.returncode == 0, (name, args, r.stderr)
    return json.loads(r.stdout)


def samples_of(path, *options):
    # In the order of a WAV file. ffmpeg applies the suggested changes of the dynamic range otherwise.
    r = subprocess.run([*FF[:-1], *options, '-i', path, '-map', '0:a:0', '-f', 's16le', '-'], capture_output=True, check=True, timeout=60)
    return [x for x, in struct.iter_unpack('<h', r.stdout)]


def alike(a, b, channels):
    # Each channel has a tone of its own, so that exchanged channels would differ by far more. What is left is
    # the noise of both decoders, whose level is free (§6.3.4).
    assert a and len(a) == len(b), (len(a), len(b))
    for c in range(channels):
        pairs = list(zip(a[c::channels], b[c::channels]))
        rest = math.sqrt(sum((x-y)**2 for x, y in pairs)/len(pairs))
        level = math.sqrt(sum(x*x for x, _ in pairs)/len(pairs))
        assert rest < 8 and level > 500, (c, rest, level)


def programs(d):
    wav, out = d/'in.wav', d/'out.wav'
    masks = {'mono': (1, None), 'stereo': (2, None), '3.0': (3, 0x7), '3.0(back)': (3, 0x103), '4.0': (4, 0x107),
             'quad(side)': (4, 0x603), '5.0(side)': (5, 0x607), '5.1(side)': (6, 0x60F), '2.1': (3, 0xB)}
    for layout, (count, mask) in masks.items():
        low = {'5.1(side)': 3, '2.1': 2}.get(layout)
        tones = '|'.join(f'0.2*sin(2*PI*{50 if i == low else 300*(i+1)}*t)' for i in range(count))
        run(*FF, '-f', 'lavfi', '-i', f"aevalsrc='{tones}':c={layout}:s=48000:d=1.5", wav)
        for codec in ('ac3', 'eac3'):
            files = [codec, 'mp4', 'mkv', 'ts'] if count in (2, 6) else [codec]
            for suffix in files:
                src = d/('a.'+suffix)
                run(*FF, '-i', wav, '-c:a', codec, '-b:a', '448k', src)
                report = program('decode', src, '--output', out, '--overwrite')
                found = report['decode']
                assert (found['codec_name'], found['channels'], found['dialogue_level']) == (codec, count, -31), found
                head = out.read_bytes()[:48]
                stated = struct.unpack('<I', head[40:44])[0] if head[20:22] == b'\xfe\xff' else None
                assert stated == mask, (layout, suffix, stated)
                alike(samples_of(out), samples_of(src, '-drc_scale', '0'), count)
                if count == 2:
                    program('faults', src)
                    if suffix == codec:
                        # convert encodes the sound again as AAC.
                        program('convert', src, '--gain', '-3', '--output', d/'b.mp4', '--overwrite')
                        assert program('probe', d/'b.mp4')['streams'][0]['codec_name'] == 'aac'
            # The frames are copied, and a part of them sounds like that part of the whole.
            raw = d/('a.'+codec)
            whole = samples_of(raw, '-drc_scale', '0')
            for suffix in ('mp4', 'mov', 'mkv', 'ts'):
                copy, part = d/('copy.'+suffix), d/('part.'+suffix)
                if (codec, suffix) == ('eac3', 'ts'):
                    program('remux', raw, '--output', copy, '--overwrite', fails='unsupported_codec')
                    continue
                program('remux', raw, '--output', copy, '--overwrite')
                assert samples_of(copy, '-drc_scale', '0')[:len(whole)] == whole, (layout, suffix)
                if suffix == 'ts':
                    # A part of it has whole frames (containers-spec.md §8).
                    continue
                # 48 samples behind the start of a frame, which need the frame in front of it.
                program('cut', copy, '--start', '0.257', '--end', '1', '--output', part, '--overwrite')
                program('decode', part, '--output', out, '--overwrite')
                alike(samples_of(out), whole[12336*count:48000*count], count)

    # Two channels of which one has the low frequencies are not left and right.
    for codec in ('ac3', 'eac3'):
        src = d/('low.'+codec)
        run(*FF, '-f', 'lavfi', '-i', 'aevalsrc=0.2*sin(2*PI*300*t)|-0.2*sin(2*PI*300*t):c=FC+LFE:s=48000:d=1', '-c:a', codec, src)
        found = program('decode', src, '--output', out, '--overwrite')['decode']
        assert found['channels'] == 2 and struct.unpack('<I', out.read_bytes()[40:44])[0] == 0xC, found
        program('convert', src, '--gain', '-3', '--output', d/'low.mp4', '--overwrite', fails='unsupported_channel_config')
        report = program('analyze', src)
        assert [report[part]['status'] for part in ('silence', 'loudness')] == ['unavailable']*2, report
        report = program('faults', src)
        reasons = [s['reason'] for s in report['not_examined'] if s['kind'] == 'opposite_phase']
        assert reasons == ['the two channels are not left and right'], report

    # A wave beyond full scale is whole if it is made quieter.
    src = d/'loud.ac3'
    run(*FF, '-f', 'lavfi', '-i', 'aevalsrc=1.4*sin(2*PI*300*t)|1.4*sin(2*PI*300*t):s=48000:d=1', '-c:a', 'ac3', '-b:a', '448k', src)
    program('convert', src, '--gain', '-9', '--output', d/'b.mp4', '--overwrite')
    level = [x/32768 for x in samples_of(d/'b.mp4')[9600:86400]]
    peak, mean = max(map(abs, level)), math.sqrt(sum(x*x for x in level)/len(level))
    assert abs(peak/mean - math.sqrt(2)) < 0.02 and abs(peak - 1.4*10**(-9/20)) < 0.02, (peak, mean)

    # Two files, each with a tag of its own, put together to one.
    id3 = b'ID3\x04\0\0\0\0\0\x0a' + bytes(10)
    for codec, suffix in (('ac3', 'ac3'), ('eac3', 'eac3'), ('aac', 'aac')):
        src = d/('a.'+suffix)
        run(*FF, '-i', wav, '-ac', '2', '-c:a', codec, *(['-f', 'adts', '-write_id3v2', '0'] if codec == 'aac' else []), src)
        one, two = src.read_bytes(), d/('two.'+suffix)
        count = program('probe', src)['streams'][0]['duration']
        for between, behind, code in [(id3, b'', None), (id3*2, b'TAG'+bytes(125), None), (id3, b'', None), (id3+b'1234567890123456', b'', 'invalid_bitstream')]:
            two.write_bytes(id3 + one + between + one + behind)
            report = program('decode', two, '--output', out, '--overwrite', fails=code)
            if not code:
                assert len(samples_of(out)) == 2*round(2*count*48000), (suffix, len(samples_of(out)), count)
                assert 'tags between the frames of the sound' in report['input']['left_out'], report['input']

    # At these rates, a frame has three, two or one of the six blocks.
    for rate in ('1500k', '2500k', '5000k'):
        for suffix in ('eac3', 'mkv', 'mp4'):
            src = d/('b.'+suffix)
            run(*FF, '-i', wav, '-t', '1', '-c:a', 'eac3', '-b:a', rate, src)
            program('decode', src, '--output', out, '--overwrite')
            alike(samples_of(out), samples_of(src, '-drc_scale', '0'), 3)

    # A decoder of AAC needs the frame in front of the first one, and an MP4 says so.
    adts = d/'a.aac'
    run(*FF, '-i', wav, '-ac', '2', '-c:a', 'aac', adts)
    program('remux', adts, '--output', d/'copy.mp4', '--overwrite')
    assert b'sgpd' in (d/'copy.mp4').read_bytes()
    program('decode', adts, '--output', out, '--overwrite')
    alike(samples_of(out), samples_of(adts), 2)

    raw = d/'a.ac3'
    run(*FF, '-i', wav, '-c:a', 'ac3', '-b:a', '192k', raw)
    data, size, bad = raw.read_bytes(), 768, d/'bad.ac3'
    for what, content, code in [('a changed byte', data[:5*size+99]+bytes([data[5*size+99] ^ 4])+data[5*size+100:], 'invalid_bitstream'),
                                ('a lost byte', data[:5*size+99]+data[5*size+100:], 'invalid_bitstream'),
                                ('less than a frame', data[:size-9], 'truncated')]:
        bad.write_bytes(content)
        (d/'bad.wav').unlink(missing_ok=True)
        program('decode', bad, '--output', d/'bad.wav', fails=code)
        assert not (d/'bad.wav').exists(), what
    bad.write_bytes(data[:5*size+99])
    report = program('decode', bad, '--output', out, '--overwrite')
    assert report['input']['left_out'] == ['an incomplete frame at the end (99 bytes)'], report['input']


if __name__ == '__main__':
    run('cargo','build','--release','--bins','--example','ac3_decode','--example','ac3_encode')
    with TemporaryDirectory() as tmp:
        for first,last in [(2,5),(4,7),(5,9)]:
            for code in [None,10]:
                extension(Path(tmp), first, last, code)
        for rate in (32000,44100,48000):
            for count in (1,2,6):
                for codec in ('ac3','eac3'):
                    external(Path(tmp), rate, count, codec)
                internal(Path(tmp), rate, count)
        programs(Path(tmp))
    print('18 external, 6 spectral extension and 9 OMVA streams compared, and the programs with 9 layouts')
