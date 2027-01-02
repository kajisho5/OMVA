"""Layer I with a checksum and Layer II, judged by ffmpeg. An argument names another program than the example of this tree."""
from pathlib import Path
from tempfile import TemporaryDirectory
import subprocess,sys,struct,json

program=Path(sys.argv[1] if sys.argv[1:] else Path(__file__).parents[2]/'target/release/examples/mpeg_audio_codec').resolve()
def crc(protected):
    # Polynomial long division over GF(2), all-one initial register.
    dividend=(int.from_bytes(protected,'big') << 16) ^ (65535 << (len(protected)*8))
    while dividend.bit_length()>16:
        dividend ^= 0x18005 << (dividend.bit_length()-17)
    return dividend.to_bytes(2,'big')

def frame(ext):
    # 384 kbps at 48 kHz. 96 four-byte slots.
    h=bytes([255,254,0xc4,0x40 | ext<<4])
    alloc=bytes((32+4*(ext+1))//2)
    return (h+crc(h[2:]+alloc)+alloc).ljust(384,b'\0')

def run(d):
    batch=bytearray()
    for e in range(4):
        src=d/f'phase{e}.mp1'
        dst=src.with_suffix('.pcm')
        p=frame(e)
        src.write_bytes(p*8)
        subprocess.run([program,'decode',src,dst],check=True,timeout=10)
        assert dst.read_bytes()==bytes(8*384*4)
        for strict in [False,True]:
            r=subprocess.run(['ffmpeg','-v','error','-xerror','-err_detect','crccheck' if strict else 'ignore_err',
                              '-f','mp3','-c:a','mp1','-i',src,'-f','s16le','-'],capture_output=True,timeout=15)
            print(e,strict,r.returncode,r.stderr[:140],flush=True)
            if not strict or not r.returncode:
                assert not r.returncode and r.stdout==dst.read_bytes()
        # Deliberate CRC changes in initial state, complemented result,
        # byte order, included header region and the two allocation boundaries.
        n=16+2*(e+1)
        good=p[2:4]+bytes(n)
        faults=[crc(bytes(a^255 for a in good[:2])+good[2:]),
                bytes(a^255 for a in p[4:6]),p[4:6][::-1],crc(p[:4]+bytes(n)),
                crc(good[:-2]),crc(good+bytes(2))]
        for check in faults:
            assert check!=p[4:6]
            batch.extend(struct.pack('<I',len(p))+p[:4]+check+p[6:])
        for i in range(1,513):
            check=(int.from_bytes(p[4:6],'big')^i).to_bytes(2,'big')
            batch.extend(struct.pack('<I',len(p))+p[:4]+check+p[6:])
    bad=d/'bad'
    bad.write_bytes(batch)
    r=subprocess.run([program,'--check-corrupt',bad],capture_output=True,check=True,timeout=30)
    print(r.stdout)
    assert json.loads(r.stdout)['rejected']==2072
    for hz,kbps in [(44100,192),(48000,256),(32000,192),(24000,128)]:
        pcm=d/f'{hz}.pcm'
        coded=d/f'{hz}.mp2'
        out=d/f'{hz}.out'
        pcm.write_bytes(bytes(103*1152*4))
        subprocess.run([program,'encode',str(hz),'2',str(kbps),pcm,coded,'--crc'],check=True,timeout=90)
        data=coded.read_bytes()
        offset=0
        for j in range(1,104):
            h=data[offset:offset+4]
            assert len(h)==4 and h[1]&7==4
            offset+=144000*kbps//hz+((h[2]>>1)&1)
            assert abs(offset*hz-144000*kbps*j)<hz
        assert offset==len(data)
        subprocess.run([program,'decode',coded,out],check=True,timeout=15)
        check=subprocess.run(['ffmpeg','-v','error','-xerror','-err_detect','crccheck','-f','mp3',
                                     '-i',coded,'-f','s16le','-'],capture_output=True,timeout=15,check=True)
        assert not check.stderr,check.stderr
        ref=check.stdout
        print(hz,offset,len(ref),flush=True)
        assert out.read_bytes()==pcm.read_bytes()==ref
with TemporaryDirectory() as directory:
    run(Path(directory))
