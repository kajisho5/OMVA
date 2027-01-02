"""Known 16 kHz PCM. Compare both decoders and a libopus CBR round trip."""
from pathlib import Path
import math
import runpy
import struct
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[2]
page = runpy.run_path(str(root/'tests/opus/run_tests.py'))['page']
if len(sys.argv)==1:
    subprocess.run(['cargo','test','--lib','opus::'],check=True)
    subprocess.run(['cargo','build','--release','--example','opus_packet','--example','opus_decode'],check=True)
    bins = root/'target/release/examples'
else:
    bins = Path(sys.argv[1])


def run(*args):
    return subprocess.run(args,check=True,stdout=subprocess.PIPE,timeout=60).stdout


def mux(data,ch,duration,rate):
    head = b'OpusHead'+struct.pack('<BBHIhB',1,ch,0,16000,0,0)
    pages = [page(head,2,0,0),page(b'OpusTags'+bytes(8),0,0,1)]
    while data:
        size, = struct.unpack_from('>I',data)
        assert size==duration*rate//384000
        p = data[8:8+size]
        data = data[8+size:]
        assert len(p)==size
        pages.append(page(p,0 if data else 4,duration*(len(pages)-1),len(pages)))
    return b''.join(pages)


def signal(i,c):
    t = i/48000
    return round(9000*math.sin(2*math.pi*((230+110*c)*t+170*t*t))+
                 3500*math.sin(2*math.pi*(670+170*c)*t))


def samples(data):
    return [x for x, in struct.iter_unpack('<h',data)]


def snr(a,b):
    assert len(a)==len(b) and a
    return round(10*math.log10(sum(x*x for x in a)/max(1,sum((x-y)**2 for x,y in zip(a,b)))),2)


def measure(d,ch,rate):
    raw = d/'input.pcm'
    bits = d/'packets'
    own = d/'decoded.pcm'
    full = [signal(i,c) for i in range(48000) for c in range(ch)]
    raw.write_bytes(b''.join(struct.pack('<h',signal(3*i,c)) for i in range(16000) for c in range(ch)))
    run(bins/'opus_packet',str(ch),str(rate),'cbr','8',raw,bits)
    run(bins/'opus_decode',bits,own)
    stream = d/'own.ogg'
    stream.write_bytes(mux(bits.read_bytes(),ch,960,rate))
    ref = d/'lib.ogg'
    ff = ['ffmpeg','-v','error','-xerror']
    def baseline(mode,path):
        run(*ff,'-f','s16le','-ar','16000','-ac',str(ch),'-i',raw,'-c:a','libopus',
        '-application',mode,'-frame_duration','20','-vbr','off','-b:a',str(rate),path)
    voice = d/'voip.ogg'
    baseline('voip',voice)
    baseline('audio',ref)
    def decode(path):
        return samples(run(*ff,'-c:a','libopus','-i',path,'-ar','48000','-f','s16le','-'))
    a = samples(own.read_bytes())[::3-ch]
    b,c = decode(stream),decode(ref)
    assert len(a)==len(b)==len(c)==len(full)
    # WB resampler + stereo unmixing = 34 + 3 samples. Ogg pre-skip
    # already compensates the libopus encoder delay on the reference arm.
    offset = 37*ch
    quality = [snr(full[:-offset],x[offset:]) for x in (a,b)]
    quality += [snr(full,c),snr(b,a)]
    print(ch,rate,*quality,snr(full,decode(voice)),flush=True)
    assert min(quality)>18


for channels in [1,2]:
    for bps in [64000,96000,128000]:
        with tempfile.TemporaryDirectory() as folder:
            measure(Path(folder),channels,bps)
