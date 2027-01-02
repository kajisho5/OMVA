"""Synthetic files and independently generated signatures. Never ship keys."""
import hashlib
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
EXE = ROOT / "target" / "release" / "examples" / "full_metadata"


def invoke(*args, ok=True):
    r = subprocess.run([EXE, *args], capture_output=True, timeout=30)
    if ok:
        assert not r.returncode, (args, r.stderr[:400])
    else:
        assert r.returncode == 1 and b"panicked" not in r.stderr, (args, r.returncode, r.stderr)
    return r.stdout.decode().strip()


def openssl(*args):
    subprocess.run(["openssl", *args], capture_output=True, check=True, timeout=90)


def head(tag, n):
    if n < 24:
        return bytes([tag*32+n])
    size = next(i for i in range(4) if n < 1 << (8 << i))
    return bytes([tag*32+24+size]) + n.to_bytes(1 << size, "big")


def cbor(v):
    if v is None:
        return b"\xf6"
    if isinstance(v, int):
        return head(0, v) if v >= 0 else head(1, -1-v)
    if isinstance(v, str):
        return head(3, len(v.encode()))+v.encode()
    if isinstance(v, bytes):
        return head(2, len(v))+v
    if isinstance(v, list):
        return head(4, len(v))+b"".join(map(cbor, v))
    return head(5, len(v))+b"".join(cbor(k)+cbor(x) for k, x in v.items())


def keypair(tmp, algo):
    key, cert = tmp/"key", tmp/"cert"
    openssl("genpkey", "-algorithm", *algo, "-out", key)
    openssl("req", "-x509", "-new", "-key", key, "-days", "1", "-subj", "/CN=Fixture",
            "-outform", "DER", "-out", cert)
    return key, cert.read_bytes()


def sign(tmp, key, algo, data):
    src, dest = tmp/"message", tmp/"signature"
    src.write_bytes(data)
    if algo == -8:
        openssl("pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", src, "-out", dest)
    else:
        params = ["-sigopt", "rsa_padding_mode:pss", "-sigopt", "rsa_pss_saltlen:32"] if algo == -37 else []
        openssl("dgst", "-sha256", "-sign", key, *params, "-out", dest, src)
    raw = dest.read_bytes()
    if algo == -7:
        # COSE stores two unsigned fixed-width integers.
        result = b""
        p = 2
        for _ in range(2):
            assert raw[p] == 2
            length = raw[p+1]
            result += int.from_bytes(raw[p+2:p+2+length], "big").to_bytes(32, "big")
            p += 2+length
        assert p == len(raw)
        return result
    return raw


def signatures(tmp):
    body, env = tmp/"claim", tmp/"envelope"
    for n in [0, 1, 55, 56, 63, 64, 65, 111, 112, 128, 1048577]:
        data = bytes(range(256))*(n//256)+bytes(range(n%256))
        body.write_bytes(data)
        assert invoke("sha256", body) == hashlib.sha256(data).hexdigest()
    for alg, config in [(-7, ["EC", "-pkeyopt", "ec_paramgen_curve:P-256"]),
                        (-8, ["ED25519"]),
                        (-37, ["RSA", "-pkeyopt", "rsa_keygen_bits:2048"]),
                        (-37, ["RSA-PSS", "-pkeyopt", "rsa_keygen_bits:3072"])]:
        _, other = keypair(tmp, config)
        key, cert = keypair(tmp, config)
        for protected in [True, False]:
            data = cbor({"signature": "self#jumbf=c2pa.signature", "dc:title": "Test 例", "alg": "sha256"})
            hdr = cbor({1: alg, 33: [cert]} if protected else {1: alg})
            extra = {} if protected else {"x5chain": cert}
            sig = sign(tmp, key, alg, cbor(["Signature1", hdr, b"", data]))
            encoded = b"\xd2"+cbor([hdr, extra, None, sig])
            body.write_bytes(data)
            env.write_bytes(encoded)
            assert f"signature {alg} matches" in invoke("signature", body, env)
            body.write_bytes(data+b"!")
            invoke("signature", body, env, ok=False)
            body.write_bytes(data)
            for wrong in [encoded[:-1]+bytes([encoded[-1]^1]), encoded[:-1],
                          b"\xd2"+cbor([hdr, extra, data, sig]),
                          b"\xd2"+cbor([hdr, {**extra, 1: alg}, None, sig])]:
                env.write_bytes(wrong)
                invoke("signature", body, env, ok=False)
            if not protected:
                env.write_bytes(b"\xd2"+cbor([hdr, {"x5chain": other}, None, sig]))
                invoke("signature", body, env, ok=False)
        manifests(tmp, alg, key, cert)
        print("verified", config, flush=True)


def box(kind, data):
    return (len(data)+8).to_bytes(4, "big")+kind+data


def jumb(kind, label, children):
    uuid = kind+bytes.fromhex("00110010800000aa00389b71")
    return box(b"jumb", box(b"jumd", uuid+b"\x03"+label.encode()+b"\0")+children)


def manifests(tmp, alg, key, cert):
    data = b"header----payload"
    asset = tmp/"asset"
    asset.write_bytes(data)
    digest = hashlib.sha256(b"headerpayload").digest()
    assertion = jumb(b"cbor", "c2pa.hash.data", box(b"cbor", cbor({
        "alg": "sha256", "hash": digest, "pad": bytes(16), "exclusions": [{"start": 6, "length": 4}]})))
    assertions = jumb(b"c2as", "c2pa.assertions", assertion)
    label = "urn:c2pa:87dfa333-c2aa-4505-80cb-1234567890ab"
    body = cbor({"signature": "self#jumbf=/c2pa/"+label+"/c2pa.signature", "dc:title": "Example",
                 "alg": "sha256", "created_assertions": [{"url": "self#jumbf=c2pa.assertions/c2pa.hash.data",
                 "hash": hashlib.sha256(assertion[8:]).digest()}]})
    protected = cbor({1: alg, 33: cert})
    sig = sign(tmp, key, alg, cbor(["Signature1", protected, b"", body]))
    envelope = b"\xd2"+cbor([protected, {}, None, sig])
    inner = jumb(b"c2ma", label, assertions+jumb(b"c2cl", "c2pa.claim.v2", box(b"cbor", body))+
                 jumb(b"c2cs", "c2pa.signature", box(b"cbor", envelope)))
    store = jumb(b"c2pa", "c2pa", inner)
    path = tmp/"manifest.c2pa"
    path.write_bytes(store)
    assert "data hash matches" in invoke("manifest", path, asset)
    asset.write_bytes(b"header1234payload")
    invoke("manifest", path, asset)
    asset.write_bytes(data+b"!")
    invoke("manifest", path, asset, ok=False)
    for wrong in [store.replace(b"Example", b"Changed"), store.replace(digest, bytes(32)),
                  store[:-1], jumb(b"c2pa", "c2pa", inner+inner)]:
        path.write_bytes(wrong)
        invoke("manifest", path, ok=False)
    # RFC 7932 stream, 16-bit window, one uncompressed block and empty last block.
    plain = ((1 << 20) | ((len(inner)-1) << 4)).to_bytes(3, "little")+inner+b"\3"
    path.write_bytes(jumb(b"c2pa", "c2pa", jumb(b"c2cm", label, box(b"brob", plain))))
    assert "assertions=true" in invoke("manifest", path)


def sync(n, count=4):
    return bytes((n >> (7*i)) & 127 for i in reversed(range(count)))


def unsync(b):
    out = bytearray()
    for i, x in enumerate(b):
        out.append(x)
        if x == 255 and (i+1 == len(b) or b[i+1] == 0 or b[i+1] >= 224):
            out.append(0)
    return bytes(out)


def id3files(tmp):
    import zlib
    for version in [2, 3, 4]:
        for case, (marker, charset, bom) in enumerate([(0, "latin1", b""), (1, "utf-16-le", b"\xff\xfe"),
                    (1, "utf-16-be", b"\xfe\xff"), (2, "utf-16-be", b""), (3, "utf8", b"")]):
            if version < 4 and marker > 1:
                continue
            sample = "éÿ" if marker == 0 else "試験📷"
            title = bytes([marker])+bom+sample.encode(charset)
            picture = (b"\x00PNG" if version == 2 else b"\x00image/png\0")+b"\x03desc\0\xff\xe0\xff\0\x00"
            def frame(name, data, flag=0):
                if version == 2:
                    return name+len(data).to_bytes(3, "big")+data
                size = len(data).to_bytes(4, "big") if version == 3 else sync(len(data))
                return name+size+bytes([0, flag])+data
            first = frame(b"PIC" if version == 2 else b"APIC", unsync(picture) if version == 4 else picture,
                          2 if version == 4 else 0)
            last = frame(b"XXX" if version == 2 else b"PRIV", b"unnamed\0"+bytes(range(225)))
            if version == 2:
                mid = frame(b"TT2", title)
            elif version == 3:
                mid = frame(b"TIT2", len(title).to_bytes(4, "big")+b"\x07"+zlib.compress(title), 160)
            else:
                mid = frame(b"TIT2", b"\x07"+sync(len(title))+zlib.compress(title), 73)
            prefix = b"audio" if version == 4 else b""
            suffix = b"TAG"+bytes(125) if version == 4 else b"\xff\xfb"+bytes(range(256))
            def assemble(content):
                if version == 4:
                    data = sync(12)+b"\1\x20\5"+sync(zlib.crc32(content), 5)+content
                    flags = 80
                elif version == 3:
                    crc = zlib.crc32(content).to_bytes(4, "big")
                    data = unsync(bytes.fromhex("0000000a800000000005")+crc+content+bytes(5))
                    flags = 192
                else:
                    data = unsync(content)
                    flags = 128
                h = bytes([version, 0, flags])+sync(len(data))
                return prefix+b"ID3"+h+data+(b"3DI"+h if version == 4 else b"")+suffix
            src = tmp/"id3"
            dst = tmp/f"changed{version}.{case}"
            end = tmp/f"deleted{version}.{case}"
            src.write_bytes(assemble(first+mid+last))
            assert sample in invoke("id3", src)
            invoke("id3", src, "1", dst, "new-"+sample)
            assert "new-"+sample in invoke("id3", dst)
            invoke("id3", dst, "1", end)
            assert end.read_bytes() == assemble(first+last)
    for v in [3, 4]:
        src, dst, end = [tmp/(str(v)+name+".mp3") for name in ["src", "dst", "end"]]
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=640:duration=1",
                        "-id3v2_version", str(v), "-metadata", "title=Original 例", "-metadata", "artist=Synth",
                        "-metadata", "album=Collection", src], check=True)
        fields = invoke("id3", src).splitlines()
        index = next(row.split()[0] for row in fields if " TIT2 " in row)
        invoke("id3", src, index, dst, "changed 日本語")
        invoke("id3", dst, index, end)
        for path, expected in [(src, "Original 例"), (dst, "changed 日本語"), (end, "")]:
            title = subprocess.check_output(["ffprobe", "-v", "error", "-show_entries", "format_tags=title",
                                             "-of", "default=nw=1:nk=1", path]).decode().strip()
            assert title == expected, title
        def stream(path):
            b = path.read_bytes()
            n = sum(x << (7*i) for i, x in enumerate(reversed(b[6:10])))
            return b[10+n:]
        assert stream(src) == stream(dst) == stream(end)
        assert "Synth" in invoke("id3", end)
    print("ID3 version, encoding, CRC, compression, padding, picture and audio checks passed", flush=True)


def profiles(tmp):
    def be(n):
        return n.to_bytes(4, "big")
    def identify(data):
        p = bytearray(data)
        for k, n in [(44, 4), (64, 4), (84, 16)]:
            p[k:k+n] = bytes(n)
        return hashlib.md5(p).digest()
    header = bytearray(128)
    header[8] = 4
    header[36:40] = b"acsp"
    header[47], header[67] = 1, 2
    value = "Synthetic".encode("utf-16-be")
    mluc = b"mluc"+bytes(4)+be(2)+be(12)+b"enUS"+be(len(value))+be(40)+b"frFR"+be(len(value))+be(40)+value
    text = b"text"+bytes(4)+b"unchanged\0"
    tags = be(3)+b"desc"+be(168)+be(len(mluc))+b"dmnd"+be(168)+be(len(mluc))+b"cprt"+be(228)+be(len(text))
    data = header+tags+mluc+bytes(2)+text+bytes(2)
    data[:4] = be(len(data))
    data[84:100] = identify(data)
    src, dst, end = [tmp/(n+".icc") for n in ["profile", "changed", "deleted"]]
    src.write_bytes(data)
    assert "Some(true)" in invoke("icc", src)
    invoke("icc", src, "desc", dst, "enUS", "Example 例")
    assert "Example 例" in invoke("icc", dst)
    invoke("icc", dst, "desc", end)
    for p in [dst, end]:
        b = p.read_bytes()
        assert b[84:100] == identify(b)
        fields = {}
        for i in range(int.from_bytes(b[128:132], "big")):
            j = 132+12*i
            at = int.from_bytes(b[j+4:j+8], "big")
            n = int.from_bytes(b[j+8:j+12], "big")
            fields[b[j:j+4]] = b[at:at+n]
        assert fields[b"dmnd"] == mluc and fields[b"cprt"] == text
        if p == dst:
            assert value in fields[b"desc"]
        else:
            assert b"desc" not in fields
    print("ICC shared elements, localized strings and profile IDs passed", flush=True)


def packets(tmp):
    xml = """\ufeff<?xpacket begin="\ufeff"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<r:Description xmlns:d='http://purl.org/dc/elements/1.1/' xmlns:m="http://ns.adobe.com/xap/1.0/" m:Rating='3'>
<!-- leave untouched --><d:title><r:Alt><r:li xml:lang='x-default'>A &#x26; B</r:li>
<r:li xml:lang="ja"><![CDATA[字幕 <>]]></r:li></r:Alt></d:title>
<d:source r:resource="urn:original" /><d:format/></r:Description>
</r:RDF></x:xmpmeta>   <?xpacket end="w"?>"""
    for enc in ["utf8", "utf-16le", "utf-16be", "utf-32le", "utf-32be"]:
        src = tmp/"meta.xmp"
        src.write_bytes(xml.encode(enc))
        lines = invoke("xmp", src)
        assert "A & B" in lines and "字幕 <>" in lines
        for i, old, new, val in [(0, "m:Rating='3'", "m:Rating='5'", "5"),
                                 (3, "<![CDATA[字幕 <>]]>", "変更 &amp; &lt;", "変更 & <"),
                                 (4, "urn:original", "urn:updated", "urn:updated"),
                                 (5, "<d:format/>", "<d:format>image/png</d:format>", "image/png")]:
            dst = tmp/f"x{i}-{enc}"
            invoke("xmp", src, str(i), dst, val)
            assert dst.read_bytes() == xml.replace(old, new).encode(enc)
        remove = tmp/("delete-"+enc)
        invoke("xmp", src, "3", remove)
        assert remove.read_bytes() == xml.replace('<r:li xml:lang="ja"><![CDATA[字幕 <>]]></r:li>', '').encode(enc)
    print("XMP lexical preservation in five byte encodings passed", flush=True)


def test(tmp):
    packets(tmp)
    profiles(tmp)
    id3files(tmp)
    signatures(tmp)


if __name__ == "__main__":
    subprocess.run(["cargo", "build", "--release", "--example", "full_metadata"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as directory:
        test(Path(directory))
