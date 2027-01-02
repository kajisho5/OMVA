# HEVC compression experiments

From main c796241 with f83216f from codex/hevc-encoder. **The 1.3× target is met on 3 of 5 synthetic clips. Motion and screen still miss.**

The encoder now tests a global translation on each reference using clipped SAD over interior samples. Include the translation in the coding trials without changing the predictor the decoder derives. Also try sending a coded vector with no transform tree. Compare both alternatives using reconstructed squared error plus CABAC cost. Optional --temporal uses the base QP for intra, +2 for predictive and +5 for bidirectional pictures, clamped at 51. Constant QP and bitrate modes retain their original QP policy.

## Joint quality test

16 frames per clip, 256×144, 25 Hz, 8-bit 4:2:0. Compare complete Annex B streams against x265 medium CRF 28 using pinned FFmpeg 9.1. For each clip take the smallest **measured** output meeting both SSIM All and mean libvmaf at the same time. No interpolation. Before uses fixed QP. After considers fixed and temporal settings. Each measured Rust stream decoded to identical samples with OMVA and FFmpeg. VMAF saturated at 100 on 15 frames of the motion clip at QP 28, so this metric alone poorly distinguishes these cases. These are generated stress signals, not the full set of the earlier PR or a representative production workload.

|Clip|x265 bytes|Before bytes|After mode / QP|After bytes|Ratio|
|---|---:|---:|---|---:|---:|
|motion|10743|51323|temporal 24|29029|2.702|
|screen|8378|25684|temporal 24|18446|2.202|
|quiet|3422|1042|temporal 24|930|0.272|
|cuts|5815|8686|temporal 24|7147|1.229|
|grain|34676|42016|fixed 33|42016|1.212|

## All experiments

Run tests/hevc-encoder-2/measure.py hevc DECODER ENCODER ref 24 28 32 t22 t24 t26 in an empty temporary directory with absolute executable paths. The rows below include additional probes around the thresholds. Before is f83216f. Pan adds translation. Zone tried reducing the forward AC quantizer rounding bias from 1/3 to 1/6 on top of Pan. Discarded it because motion at QP 24 became both larger and worse on both metrics and the same problem occurred on other clips. Plain adds the no-residual choice to Pan. It helped motion but raised the cuts QP 28 cost from 6560 to 6611 bytes. Tier adds the optional QP offsets to Plain. Grain at QP 24 lost substantial quality. All decisions are encoder-side. No new syntax or decoder changes.

31 isolated Rust tests passed. Rejected 2,048 damaged batches with truncated or out-of-range planes. Verified subsequent encoding state. Detected seven mutations in separate test builds: horizontal precision, vertical sign, search extent, tie break, wrong source sample, reference stride index and picture number advance. First cargo test overlapped an API edit and compiled the example against the earlier library. The settled tree passed cargo test (1,126 tests), cargo clippy --lib --example hevc_encode and python3 .claude/skills/verify/check.py hevc-encoder-2. All 15 temporal encodes were reproduced.

Source: https://www.itu.int/rec/T-REC-H.265-202601-I/en §§7.4, 8.5.3.2.6–7, 8.5.3.3.3, 8.6 and 9.3. Metric descriptions: https://ffmpeg.org/ffmpeg-filters.html#libvmaf and https://ffmpeg.org/ffmpeg-filters.html#ssim

<details><summary>All samples, bytes, SSIM and VMAF</summary>

|Clip-method-QP|Bytes|SSIM|VMAF|
|---|---:|---:|---:|
|cuts-before-24|9138|0.995187|95.721441|
|cuts-before-25|8686|0.99442|95.582494|
|cuts-before-26|8075|0.993422|94.651235|
|cuts-before-27|7390|0.992092|94.712536|
|cuts-before-28|7002|0.991858|94.42009|
|cuts-before-32|5237|0.986488|91.576537|
|cuts-pan-24|8832|0.995215|95.799174|
|cuts-pan-28|6560|0.991772|94.418012|
|cuts-pan-32|4880|0.985387|91.65994|
|cuts-plain-24|8980|0.995071|95.765862|
|cuts-plain-25|8253|0.994526|95.538063|
|cuts-plain-26|7779|0.993419|94.593764|
|cuts-plain-27|7003|0.992143|94.646929|
|cuts-plain-28|6611|0.991762|94.446797|
|cuts-plain-32|4752|0.985243|91.500405|
|cuts-ref|5815|0.993621|92.246431|
|cuts-tier-22|8162|0.995322|95.857182|
|cuts-tier-24|7147|0.993816|94.933638|
|cuts-tier-26|6206|0.991495|93.962613|
|cuts-zone-24|8521|0.994862|95.573289|
|cuts-zone-28|6451|0.990278|93.422119|
|cuts-zone-32|5313|0.984353|89.767772|
|grain-before-24|162514|0.974033|81.604205|
|grain-before-28|105885|0.931807|66.683419|
|grain-before-32|54228|0.823008|45.303727|
|grain-before-33|42016|0.780965|39.707117|
|grain-before-34|30201|0.73088|33.954463|
|grain-before-35|19547|0.676967|28.744525|
|grain-before-36|9472|0.608878|21.294966|
|grain-before-37|2800|0.560795|13.941686|
|grain-pan-24|162514|0.974033|81.604205|
|grain-pan-28|105885|0.931807|66.683419|
|grain-pan-32|54228|0.823008|45.303727|
|grain-plain-24|162514|0.974033|81.604205|
|grain-plain-28|105885|0.931807|66.683419|
|grain-plain-32|54228|0.823008|45.303727|
|grain-plain-33|42016|0.780965|39.707117|
|grain-plain-34|30015|0.72986|33.907002|
|grain-plain-35|16721|0.656875|27.006036|
|grain-plain-36|4776|0.574617|15.374573|
|grain-plain-37|2925|0.563283|13.642782|
|grain-ref|34676|0.707453|34.477975|
|grain-tier-22|144872|0.96201|77.404611|
|grain-tier-24|117016|0.939479|69.873596|
|grain-tier-26|91384|0.904258|60.564701|
|grain-zone-24|146377|0.960816|76.357739|
|grain-zone-28|85034|0.892509|57.842099|
|grain-zone-32|32084|0.726989|32.947525|
|motion-before-24|51323|0.992776|99.629511|
|motion-before-25|52402|0.991496|99.602481|
|motion-before-26|47401|0.989574|99.532293|
|motion-before-27|46023|0.9877|99.491845|
|motion-before-28|38964|0.985595|99.435321|
|motion-before-32|29494|0.972899|99.10563|
|motion-pan-24|34227|0.993444|99.629511|
|motion-pan-28|26932|0.98765|99.435321|
|motion-pan-32|22845|0.974754|99.10563|
|motion-plain-24|33196|0.993459|99.629511|
|motion-plain-25|31353|0.992367|99.602481|
|motion-plain-26|30057|0.990503|99.532293|
|motion-plain-27|26062|0.988995|99.491845|
|motion-plain-28|26097|0.987749|99.435321|
|motion-plain-32|21056|0.974021|99.10563|
|motion-ref|10743|0.989216|99.583145|
|motion-tier-22|29169|0.993932|99.666498|
|motion-tier-24|29029|0.992005|99.629511|
|motion-tier-26|25407|0.988589|99.532293|
|motion-zone-24|35515|0.992237|99.494265|
|motion-zone-28|27368|0.985042|99.219141|
|motion-zone-32|18965|0.970277|98.778165|
|quiet-before-24|1042|0.996875|95.868328|
|quiet-before-25|1140|0.994838|94.272107|
|quiet-before-26|1029|0.994514|93.847488|
|quiet-before-27|934|0.994534|94.506626|
|quiet-before-28|882|0.994388|94.09448|
|quiet-before-32|753|0.993462|93.769356|
|quiet-pan-24|1057|0.996897|95.995024|
|quiet-pan-28|872|0.994273|94.281422|
|quiet-pan-32|743|0.993486|93.401709|
|quiet-plain-24|1037|0.996865|95.912499|
|quiet-plain-25|1043|0.994803|94.465868|
|quiet-plain-26|1012|0.994518|93.868629|
|quiet-plain-27|930|0.994539|94.554679|
|quiet-plain-28|872|0.994273|94.281422|
|quiet-plain-32|837|0.993716|92.635302|
|quiet-ref|3422|0.995449|93.59246|
|quiet-tier-22|1083|0.997875|97.989992|
|quiet-tier-24|930|0.996922|95.614268|
|quiet-tier-26|924|0.994601|94.047611|
|quiet-zone-24|1126|0.995273|93.916061|
|quiet-zone-28|923|0.993632|93.927809|
|quiet-zone-32|769|0.991241|92.410773|
|screen-before-23|25684|0.994931|99.757758|
|screen-before-24|24130|0.994429|99.730961|
|screen-before-25|22839|0.993951|99.719157|
|screen-before-26|21587|0.992726|99.687931|
|screen-before-28|19743|0.991567|99.668692|
|screen-before-32|15916|0.980562|99.501888|
|screen-pan-24|19862|0.995238|99.730961|
|screen-pan-28|15948|0.992303|99.668692|
|screen-pan-32|13018|0.983027|99.501888|
|screen-plain-23|22560|0.995554|99.757758|
|screen-plain-24|19078|0.995039|99.730961|
|screen-plain-25|18046|0.994293|99.719157|
|screen-plain-26|19381|0.993233|99.687931|
|screen-plain-28|15909|0.992292|99.668692|
|screen-plain-32|12329|0.982671|99.501888|
|screen-ref|8378|0.994488|99.713401|
|screen-tier-22|21782|0.995501|99.766377|
|screen-tier-24|18446|0.994508|99.730961|
|screen-tier-26|17413|0.99316|99.687931|
|screen-zone-24|20086|0.994679|99.650752|
|screen-zone-28|15787|0.990218|99.515909|
|screen-zone-32|13440|0.977484|99.259398|

</details>
