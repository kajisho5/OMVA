# Speed regression check for #273

This PR tests MPEG-2. The VP8 changes arrived separately in #279. Compared the e7df6cc decoder with 0450acf directly, in display order, including every plane byte, source index, access flag, size, chroma, field flags, progressive flag, colour, aspect ratio and error. Main c796241 has the same MPEG-2 files as e7df6cc.

## Result

Enumerated [ISO/IEC 13818-4:2004 Video bitstreams](https://standards.iso.org/ittf/PubliclyAvailableStandards/ISO_IEC_13818-4_2004_Conformance_Testing/Video/bitstreams/) recursively. Found 57 downloadable compressed video files in the 4:2:2 and main-profile trees including twilight_zone. No stream file was listed in the Tek8 directory. [H.262](https://www.itu.int/rec/T-REC-H.262/en) defines the picture syntax. This is an equivalence test, not a conformance verdict.

* 46 streams finished. Across all 57, including prefixes, 1,600 pictures and 799,099,392 sample bytes compared equal. No change in frame metadata or rejection text.
* 11 ended at the same error on both sides. Nine lacked the sequence extension, one failed at the aspect ratio, and one stopped at motion prediction after ten pictures. Output beyond these failures is unverified.
* Both rejected 2,048 distinct broken sequence headers before output. Six compiled changes to the optimized display path failed the comparator on the first uniquely owned frame of hhi_burst_422_short. They flipped luma, shortened Cb, reversed Cr, advanced the source index, inverted random access and changed width. The initial test driver could hang on a mismatch while joining its producer. Moving the channel into the thread scope fixed the harness. Repeated the full stream comparison with identical results.

## Reproduce on Linux

Use a fresh directory. Set ROOT to the checkout with both git objects and D=$ROOT/tests/check-mpeg2-vp8-speed. The build script extracts the two module versions plus math and the common metadata declarations. No integration program or codec changed in this PR.

```sh
python3 "$D/catalog.py" >files
python3 "$D/download.py"
sh "$D/build.sh" "$ROOT"
python3 "$D/run_tests.py"
python3 "$D/mutations.py"
```

<details><summary>Stream, status, pictures and bytes</summary>

```
422-profile/hhi/hhi_burst_422/hhi_burst_422_long.bits.gz reject 10 8755200 MPEG-2: motion differential -16, predictor -34 outside range at bit 8098
422-profile/hhi/hhi_burst_422/hhi_burst_422_short.bits.gz end 4 3502080
422-profile/ibm/ibm_dp_intra_422/ibm_dp_intra_422.m2v.gz end 66 48660480
422-profile/sony/sony_422_id01-1/sony_422_id01-1.bs.gz end 73 53821440
422-profile/sony/sony_422_id03-1/sony_422_id03-1.bs.gz end 60 44236800
422-profile/sony/sony_422_id13-1/sony_422_id13-1.bs.gz end 60 44236800
422-profile/tek/Tek6-422-bigBpic/Tek6.bit.gz end 4 2799360
422-profile/tek/Tek7-422-smallSlices/Tek7.bit.gz end 4 2799360
422-profile/tek/Tek9-422-uniformVLC/Tek9.bit.gz end 4 2949120
main-profile/att/att_mismatch/att.bits.gz end 132 202752
main-profile/ccett/mcp10ccett/mcp10ccett.bits.gz end 4 2488320
main-profile/chromatic/chroma_dct_type-1/test.mpg.gz end 1 518400
main-profile/compcore/ccm1/ccm1.mpg.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/gi/gi4/video.bits.gz end 4 2027520
main-profile/gi/gi6/bit_stream.gz end 4 2073600
main-profile/gi/gi7/bit_stream.gz end 4 2073600
main-profile/gi/gi_9/bit_stream.gz end 16 8294400
main-profile/gi/gi_from_tape/gi_stream.gz end 19 9849600
main-profile/hhi/hhi_burst_long/hhi_burst_long.bits.gz end 46 28615680
main-profile/hhi/hhi_burst_short/hhi_burst_short.bits.gz end 4 2488320
main-profile/ibm/ibm-bw-v3/ibm-bw.BITS.gz end 30 15552000
main-profile/lep/bits_conf_lep_11/bits_conf_lep_11.bits.gz reject 0 0 MPEG-2: aspect ratio at bit 24
main-profile/mei/MEI.stream16.long/MEI.stream16.long.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/mei/MEI.stream16v2/MEI.stream16v2.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/mei/mei.2conftest.4f/mei_2stream.4f.gz end 4 2027520
main-profile/mei/mei.2conftest.60f.new/mei_2stream.60f.new.gz end 61 30919680
main-profile/nokia/nokia6/nokia6_dual.bit.gz end 4 2488320
main-profile/nokia/nokia6/nokia6_dual_60.bit.gz end 60 37324800
main-profile/nokia/nokia_7/nokia7_dual.bit.gz end 4 2488320
main-profile/ntr/ntr_skipped_v3/ntr_skipped_v3.bits.gz end 60 37324800
main-profile/sony/sony-ct1/sony-ct1.bits.gz end 60 7096320
main-profile/sony/sony-ct2/sony-ct2.bits.gz end 24 12165120
main-profile/sony/sony-ct3/sony-ct3.bs.gz end 7 3628800
main-profile/sony/sony-ct4/sony-ct4.bs.gz end 60 31104000
main-profile/tceh/tceh_conf2/conf2.bits.gz end 31 19284480
main-profile/tcela/tcela-10-killer/tcela-10.bits.gz end 61 31622400
main-profile/tcela/tcela-14-bff-dp/tcela-14.bits.gz end 61 31622400
main-profile/tcela/tcela-14-bff-dp/tcela-14.short.bits.gz end 4 2073600
main-profile/tcela/tcela-15-stuffing/tcela-15.bits.gz end 61 31622400
main-profile/tcela/tcela-16-matrices/tcela-16.bits.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/tcela/tcela-17-dots/tcela-17.bits.gz end 2 1036800
main-profile/tcela/tcela-18-d-pict/tcela-18.bits.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/tcela/tcela-19-wide/tcela-19.bits.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/tcela/tcela-6-slices/tcela-6.bits.gz end 4 2073600
main-profile/tcela/tcela-7-slices/tcela-7.bits.gz end 61 31622400
main-profile/tcela/tcela-8-fp-dp/tcela-8.bits.gz end 4 2073600
main-profile/tcela/tcela-9-fp-dp/tcela-9.bits.gz end 61 31622400
main-profile/tek/Tek-5-long/conf4.bit.gz end 150 76032000
main-profile/tek/Tek-5.2/conf4.bit.gz end 4 2027520
main-profile/teracom/teracom_vlc4/teracom_vlc4.bin.gz end 65 40435200
main-profile/ti/TI_cl_2/TI_c1_2.bits.gz end 4 2027520
main-profile/toshiba/toshiba_DPall-0/toshiba_DPall-0.mpg.gz end 4 2073600
main-profile/twilight_zone/anonymous/mpeg_target_practice.mpg.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/twilight_zone/mei/MEI.stream17.long/MEI.stream17.long.gz end 122 36916224
main-profile/twilight_zone/mei/MEI2.stream17/MEI2.stream17.gz end 8 2420736
main-profile/twilight_zone/tcela/tcela-11v2/tcela-11v2.bits.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
main-profile/twilight_zone/tcela/tcela-12/tcela-12.bits.gz reject 0 0 MPEG-2: a sequence header without an extension, which is MPEG-1
```
</details>
