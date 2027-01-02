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
