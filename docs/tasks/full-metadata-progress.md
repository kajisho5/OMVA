# Metadata

Starting from main e7df6cc with codex/check-metadata 4c05d70 merged.
Keep the detached records API available. The file workflow needs
ID3v2.2/3/4, TIFF Exif with GPS, XMP, ICC, MP4/MOV and Matroska,
plus C2PA content and signature verification. Track original field
extents and preserve every unedited payload. A signature result must
distinguish cryptographic verification from signer trust.

## Claim signatures

Implemented FIPS 180-4 SHA-256 and SHA-512, public verification of
ES256, PS256 and Ed25519, CBOR, detached COSE_Sign1 and extraction of
subject public keys from DER certificates. RFC 6979 P-256 and RFC 8032
Ed25519 examples passed. OpenSSL generated independent P-256, Ed25519,
RSA 2048 and RSA-PSS 3072 certificates and signatures. Verified protected
and legacy unprotected chains and rejected altered messages, signatures,
substituted keys and duplicated algorithms. No path trust conclusion.

Read standard, update and compressed manifest superboxes, resolve claim
signature and assertion references, and compare SHA-256 and SHA-512
digests of assertion contents and indicated data ranges. The returned
data hash comparison is separate from validation of the exclusion
policy. OpenSSL-backed fixtures passed with an ordinary and a compressed
store. Damaging the signed bytes, assertion contents or included media
failed the respective check. No certificate path or timestamp validation.

Brotli follows RFC 7932. Extracted the normative dictionary, word
transformations and context tables from the RFC and checked all five
published CRC-32 values. A separate Node zlib executable probe produced
96 samples spanning quality 0–11, with 96 byte-exact expansions.
Next implement ID3 file edits, image metadata and container fields.

## ID3

Id3Tag indexes leading and appended v2 tags. Edit a specific frame by
index, remove it or append one. Decoded fields include arbitrary text,
comments, lyrics, links, pictures, encapsulated objects, popularity and
counters. Raw frames stay accessible. Preserve groups, compressed frame
semantics, unsynchronisation, padding and v2.4 footers. Recompute size and
extended CRC fields. The v2.2 whole-tag compression bit has no compression
scheme assigned by the standard. Private encrypted frames stay opaque.

Eleven version and encoding pairs passed with extended headers, grouped
compressed text, unsynchronisation and embedded pictures. Removing the
edited frame restored the independently constructed remaining tag and
media byte for byte. Real MP3 tags from FFmpeg 9.1 (v2.3 and v2.4) passed
the FFprobe title check before and after a length change and removal.
The audio tails compared equal.

## Exif, XMP and ICC

Exif reads little- and big-endian TIFF IFDs, Exif, GPS, page, SubIFD
and interoperability directories. Set coordinates as integer microdegrees
or edit raw typed components. Removal clears unshared GPS payloads.
Both byte orders preserved fractions across unrelated description edits.

Icc exposes original element bytes, ASCII, localized Unicode and XYZ.
Shared data survives individual tag replacement. Checked regenerated v4
profile IDs against hashlib and read a modified sRGB description back
through LittleCMS. Xmp tracks namespace-qualified attributes, structured
properties, URI values and language alternatives. Selected changes and
deletions preserved all other bytes including comments, entity spellings,
BOM, padding and wrappers in UTF-8 and both byte orders of UTF-16 and UTF-32.

## Embedded still images

JPEG APP1/APP2/APP11 (including split profiles, extended XMP and JUMBF),
PNG eXIf/iCCP/iTXt/caBX and WebP RIFF support record-level replacement
and deletion. Synthetic FFmpeg 9.1 files retained identical decoded RGB
and matched independently assembled bytes after changing descriptions,
GPS coordinates and removing Exif. Signed manifest stores also passed
extraction and signature checks from fragmented APP11, PNG and BMFF.

## Movie fields

MovieMetadata lists localized Apple titles, classic user data, indexed
QuickTime keys, covers, Matroska Segment titles, TITLE tags and attached
images. Edits update the affected ancestor sizes, chunk and fragment
addresses or EBML CRCs, seeks and cue positions. With FFmpeg 9.1,
seven synthetic movies (fast start, two fragmented addressing modes,
classic and indexed MOV, MP4 and MKV with PNG covers) passed read,
length change and deletion. Every video and audio packet hash, PTS,
DTS and duration matched both from the start and after a one-second seek.
