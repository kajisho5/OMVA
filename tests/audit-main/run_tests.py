"""Damaged headers of pictures that an audit found to be reported as sound (docs/tasks): a PNG
whose width does not belong to its checksum, and a JPEG that lists fewer components than it
states."""
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
import zlib

BIN = Path(__file__).resolve().parents[2]/'target/release'


def chunk(name,data):
    return struct.pack('>I',len(data))+name+data+struct.pack('>I',zlib.crc32(name+data))


def png():
    header=struct.pack('>IIBBBBB',4,2,8,2,0,0,0)
    return bytearray(b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',header)
                     +chunk(b'IDAT',zlib.compress(bytes(26)))+chunk(b'IEND',b''))


class DamagedHeaders(unittest.TestCase):
    def check(self,ext,good,bad):
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/('picture.'+ext)
            for name in ['probe','analyze']:
                with self.subTest(program=name):
                    path.write_bytes(good)
                    subprocess.run([BIN/name,path],capture_output=True,check=True,timeout=10)
                    path.write_bytes(bad)
                    result=subprocess.run([BIN/name,path],capture_output=True,timeout=10)
                    self.assertEqual(result.returncode,1,result.stdout[:500])
                    self.assertIn('error',json.loads(result.stderr))

    def test_png(self):
        good=png()
        bad=good.copy()
        bad[19]^=1  # 4 -> 5, keeping the original CRC and four-pixel rows.
        self.check('png',good,bad)

    def test_jpeg(self):
        good=subprocess.check_output(['ffmpeg','-v','error','-f','lavfi','-i','testsrc=size=33x21',
                                      '-frames:v','1','-c:v','mjpeg','-f','mjpeg','-'],timeout=10)
        bad=bytearray(good)
        sof=bad.index(b'\xff\xc0')
        self.assertEqual(bad[sof+9],3)
        bad[sof+9]=4  # Still only three component records.
        self.check('jpg',good,bad)


if __name__=='__main__':
    unittest.main()
