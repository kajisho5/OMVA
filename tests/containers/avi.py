"""AVI files that ffmpeg does not write: taken apart and put together again with changes."""
import struct


def chunk(name, data):
    return name + struct.pack("<I", len(data)) + data + b"\0" * (len(data) % 2)


def read(data):
    """The format of each stream as [strh, strf], and the packets as (stream, name, content, is a key picture)."""
    streams, packets, flags = [], [], []

    def walk(at, end):
        while at + 8 <= end:
            name, size = data[at:at + 4], struct.unpack_from("<I", data, at + 4)[0]
            content = data[at + 8:at + 8 + size]
            if name == b"LIST":
                walk(at + 12, at + 8 + size)
            elif name == b"strh":
                streams.append([content, None])
            elif name == b"strf":
                streams[-1][1] = content
            elif name == b"idx1":
                flags.extend(struct.unpack_from("<I", content, entry + 4)[0] & 16 for entry in range(0, size, 16))
            elif name[:2].isdigit():
                packets.append((int(name[:2]), name, content))
            at += 8 + size + size % 2

    walk(12, len(data))
    return streams, [(*packet, flag > 0) for packet, flag in zip(packets, flags, strict=True)]


def write(streams, packets):
    header = struct.pack("<14I", 40000, 0, 0, 0x10, len(packets), 0, len(streams), 0, 160, 120, 0, 0, 0, 0)
    lists = [chunk(b"LIST", b"strl" + chunk(b"strh", strh) + chunk(b"strf", strf)) for strh, strf in streams]
    media, index = b"movi", b""
    for _, name, content, is_key in packets:
        index += name + struct.pack("<3I", 16 * is_key, len(media), len(content))
        media += chunk(name, content)
    body = chunk(b"LIST", b"hdrl" + chunk(b"avih", header) + b"".join(lists)) + chunk(b"LIST", media) + chunk(b"idx1", index)
    return chunk(b"RIFF", b"AVI " + body)


def changed(header, **fields):
    """`strh` with other values."""
    places = {"scale": 20, "rate": 24, "start": 28, "length": 32, "sample_size": 44}
    header = bytearray(header)
    for name, value in fields.items():
        struct.pack_into("<I", header, places[name], value)
    return bytes(header)
