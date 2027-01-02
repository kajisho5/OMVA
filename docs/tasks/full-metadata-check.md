# Independent check of #255

Checked 42c88cc in a separate worktree. The subsequent 9fcf1b5 change only adds progress notes. This test-only branch targets main, with no changes to shared exports. With CHECK pointing to this branch's tests/check-full-metadata directory, run in the implementation checkout.

```sh
cargo build --release --lib --example full_metadata
rustc --edition 2021 --test "$CHECK/tags.rs" --extern omva=target/release/libomva.rlib -o /tmp/tag-check
/tmp/tag-check
cargo test --lib metadata::
python3 tests/full-metadata/run_tests.py
```

- Constructed 512 ID3v2.4 tags independently. Verified Unicode text through growth and shrinkage, including lengths crossing the 127-byte boundary. Compared every byte after each replacement and restoration, including the opaque PRIV record and following media sentinel. All 2048 invalid tag or frame sizes were refused.
- The new checks detected 6/6 temporary errors in synchsafe radix and shift, UTF-8 encoding ID, stored length, frame extent and content order.
- 12/12 focused library tests passed. Repository integration tests passed including seven movie layouts with packet fingerprints, timestamps and seek, image pixel preservation, XMP, ICC and OpenSSL interoperability for generated credentials.

No independent certification of metadata conformance, trust policies, arbitrary multi-file edits, exhaustive unknown fields, cross-platform runs or full workspace test.
