# Metadata progress

Detached metadata only. Unflagged ID3v2.4 UTF-8 TIT2 and APIC front cover with opaque JPEG or PNG bytes, flat TIFF EXIF ASCII fields, canonical RDF XMP rating, and ICC v4 single-record mluc description. EXIF and ICC edits preserve length and offsets. Unsupported fields or aliases are rejected on these edit paths. No container muxing, general XML, image or full profile validation. C2PA returns untrusted UUID candidates only. Matches may be spurious. No JUMBF claim decoding, signature verification or signing. Manifest changes are refused. Caller must keep signed assets out of detached edit APIs.

Linux python3 tests/metadata/run_tests.py and cargo clippy --example metadata passed. Checked length vectors and truncations, invalid ICC extent, unchanged adjacent bytes, signed record change refusal and rating bounds. Temporary synchsafe shift and UTF-16 byte order errors failed assertions. No full suite, program verifier, other OS or third-party reader tests.

https://mutagen-specs.readthedocs.io/en/latest/id3/id3v2.4.0-structure.html
https://mutagen-specs.readthedocs.io/en/latest/id3/id3v2.4.0-frames.html
https://www.cipa.jp/std/documents/e/DC-008-2012_E.pdf
https://github.com/adobe/XMP-Toolkit-SDK/raw/main/docs/XMPSpecificationPart1.pdf
https://www.color.org/specification/ICC.1-2022-05.pdf
https://spec.c2pa.org/specifications/specifications/2.2/specs/C2PA_Specification.html
