# AV1 compression experiments

Started with main c796241 and codex/av1-encoder cacd8ba. **The 1.3× target is still open on all five signals.** The new motion candidate comes from a clipped absolute difference search over the reference picture. The forward transform suppresses AC below three quarters of a step for quantizer indices 8 and up. Optional --temporal spends more bits on anchors, using the key index, +8 for predictive and +20 for paired frames, capped at 255. No decoder or shared program changes.

## Comparison

Used five deterministic clips of 16 frames at 256×144, 8-bit 4:2:0. The reference is SVT-AV1 preset 8, CRF 35, lp=2. Compare total IVF bytes. Choose the smallest measured candidate meeting **both** SSIM All and mean VMAF, without interpolation. Every Rust encode was decoded with OMVA and the pinned FFmpeg 9.1, checking complete raw output equality. Scored all 16 frames as raw 25 Hz for both sides, disregarding IVF time base. This is a small synthetic workload. Near saturation tiny changes to VMAF can determine whether a candidate passes.

|Clip|SVT bytes|Before bytes|After mode / index|After bytes|Ratio|
|---|---:|---:|---:|---:|---:|
|motion|7630|29444|temporal 22|26310|3.448|
|screen|10849|unmatched|unmatched|—|—|
|quiet|1160|3383|fixed 7|3068|2.645|
|cuts|4997|8632|temporal 24|6782|1.357|
|grain|46241|118771|fixed 93|78015|1.687|

Run tests/av1-encoder-2/measure.py av1 DECODER ENCODER ref 36 64 92 t24 in an empty directory with absolute executable paths. Extra probes near crossings appear below. Before is the previous encoder. Pan adds only the translation candidate. At index 36 this lowered cuts from 8632 to 7664 bytes but raised motion from 25001 to 25196. After adds AC suppression and, for rows prefixed with t on the index, temporal offsets. AC suppression cut quiet at 36 to 2146 bytes from 2916 at lower quality. Grain has a sharp quality drop around 95. On screen, 8 scored 0.999229 / 99.838893 against 0.999086 / 99.839285. Temporal 14 exceeded only VMAF. Sharp disabled filtering on screen at 8–15 in scratch. None passed both measures. Discarded.

33 isolated Rust tests passed, including 2,048 damaged batches with a truncated second frame or out-of-range sample and an encoder state check afterwards. Seven faulty test builds failed for horizontal precision, vertical sign, search extent, tie break, wrong source sample, reference stride index and paired frame quantizer. cargo test (1,128 tests), cargo clippy --lib --example av1_encode and python3 .claude/skills/verify/check.py av1-encoder-2 passed.

Sources: [AV1 Bitstream & Decoding Process Specification](https://github.com/AOMediaCodec/av1-spec/tree/5e04f3f75e73a5898d7616c47c52f032144b8f80) §§7.10–7.14, [libvmaf](https://ffmpeg.org/ffmpeg-filters.html#libvmaf), [SSIM](https://ffmpeg.org/ffmpeg-filters.html#ssim). Search, quantizer decisions and thresholds are encoder choices.

<details><summary>All measurements</summary>

|Clip-method-index|Bytes|SSIM|VMAF|
|---|---:|---:|---:|
|cuts-after-24|7939|0.998635|97.427742|
|cuts-after-36|7357|0.997513|96.255054|
|cuts-after-40|7387|0.996924|96.873718|
|cuts-after-48|6480|0.996929|97.52085|
|cuts-after-64|5578|0.996019|96.789505|
|cuts-after-92|4363|0.994016|95.605618|
|cuts-after-t24|6782|0.998218|97.240689|
|cuts-after-t26|7598|0.998291|97.132859|
|cuts-after-t28|7097|0.998231|96.436616|
|cuts-after-t30|6867|0.997712|97.479684|
|cuts-after-t32|7317|0.997413|96.671282|
|cuts-after-t34|7892|0.997135|97.022938|
|cuts-after-t36|6555|0.997203|96.575265|
|cuts-before-24|8718|0.998366|97.544628|
|cuts-before-36|8632|0.997462|96.558699|
|cuts-before-40|7314|0.99711|96.86492|
|cuts-before-48|7374|0.996749|97.34254|
|cuts-before-64|7047|0.995445|96.906804|
|cuts-before-92|5797|0.994349|95.76448|
|cuts-pan-36|7664|0.997477|96.559067|
|cuts-pan-64|5761|0.995473|96.935242|
|cuts-pan-92|5211|0.994471|95.760143|
|cuts-ref|4997|0.997294|95.947511|
|grain-after-100|6853|0.57733|17.784571|
|grain-after-36|230381|0.991022|92.745426|
|grain-after-64|170610|0.975132|84.082332|
|grain-after-72|157220|0.968662|81.22603|
|grain-after-74|154498|0.967355|80.754013|
|grain-after-76|150925|0.964921|79.753316|
|grain-after-78|148048|0.962457|79.025351|
|grain-after-80|144116|0.958013|77.967449|
|grain-after-81|142957|0.956321|77.800193|
|grain-after-82|141242|0.956846|77.307743|
|grain-after-83|138888|0.953504|76.326799|
|grain-after-84|136670|0.951147|75.762779|
|grain-after-85|133155|0.943134|74.104432|
|grain-after-86|130984|0.940517|73.202815|
|grain-after-87|125332|0.927414|71.128504|
|grain-after-88|123632|0.926006|70.888374|
|grain-after-89|113348|0.898375|66.242629|
|grain-after-90|111549|0.89598|65.717701|
|grain-after-91|99468|0.863719|60.925003|
|grain-after-92|98971|0.864931|60.647931|
|grain-after-93|78015|0.803186|51.951044|
|grain-after-94|76826|0.801612|51.62094|
|grain-after-95|62319|0.758662|45.410441|
|grain-after-96|41298|0.693199|37.231945|
|grain-after-97|33238|0.667806|33.86523|
|grain-after-98|16534|0.611121|25.459826|
|grain-after-99|12767|0.598657|23.143622|
|grain-after-t68|139907|0.948994|75.934603|
|grain-after-t72|126712|0.922823|70.884007|
|grain-before-116|1728|0.559161|8.437018|
|grain-before-132|1559|0.558201|7.480047|
|grain-before-148|1455|0.556799|8.990965|
|grain-before-164|1150|0.555986|7.630916|
|grain-before-36|236788|0.992876|94.557956|
|grain-before-64|183320|0.981249|88.977926|
|grain-before-72|153354|0.938466|78.956297|
|grain-before-74|118771|0.864565|65.256786|
|grain-before-78|54667|0.708834|41.81074|
|grain-before-81|17200|0.603466|26.594261|
|grain-before-82|15675|0.600192|25.85554|
|grain-before-83|8068|0.578026|20.455598|
|grain-before-85|5509|0.570294|16.82763|
|grain-before-86|5032|0.569043|16.180651|
|grain-before-87|3638|0.564431|13.600668|
|grain-before-89|3553|0.564185|13.123797|
|grain-before-90|3136|0.563389|12.58116|
|grain-before-91|2871|0.562581|10.819889|
|grain-before-92|2864|0.562633|11.171607|
|grain-pan-36|236795|0.992877|94.570115|
|grain-pan-64|183322|0.98125|88.970876|
|grain-pan-92|2888|0.562535|11.177412|
|grain-ref|46241|0.801808|46.036132|
|motion-after-18|30394|0.998087|99.818329|
|motion-after-24|28055|0.997175|99.817467|
|motion-after-30|26915|0.996666|99.811712|
|motion-after-36|24517|0.996418|99.817438|
|motion-after-64|19685|0.991223|99.725803|
|motion-after-92|16232|0.985067|99.66811|
|motion-after-t16|28012|0.997635|99.834557|
|motion-after-t22|26310|0.997131|99.82308|
|motion-before-14|33941|0.998333|99.818017|
|motion-before-24|29444|0.996808|99.821846|
|motion-before-30|27168|0.996246|99.821791|
|motion-before-36|25001|0.995972|99.810227|
|motion-before-64|20217|0.99122|99.73732|
|motion-before-92|17812|0.985266|99.670006|
|motion-pan-36|25196|0.996142|99.810227|
|motion-pan-64|20722|0.991205|99.73732|
|motion-pan-92|17583|0.986196|99.670006|
|motion-ref|7630|0.99677|99.787257|
|quiet-after-16|5878|0.99775|95.528673|
|quiet-after-24|2655|0.997005|94.136836|
|quiet-after-36|2146|0.994784|93.440797|
|quiet-after-4|3636|0.999759|98.613888|
|quiet-after-64|1507|0.994216|93.795325|
|quiet-after-7|3068|0.999705|98.608921|
|quiet-after-8|10112|0.998519|96.205082|
|quiet-after-92|1512|0.993354|94.340381|
|quiet-after-t14|5797|0.998298|95.495766|
|quiet-after-t6|5863|0.998422|95.874213|
|quiet-before-16|5449|0.998159|95.435227|
|quiet-before-24|3383|0.997097|95.241831|
|quiet-before-36|2962|0.995037|93.698299|
|quiet-before-64|1703|0.994043|93.904724|
|quiet-before-8|12716|0.998428|96.217305|
|quiet-before-92|1512|0.993354|94.340381|
|quiet-pan-36|2916|0.995036|93.601752|
|quiet-pan-64|1703|0.994043|93.904724|
|quiet-pan-92|1512|0.993354|94.340381|
|quiet-ref|1160|0.997004|94.948859|
|screen-after-1|29878|0.998764|99.838913|
|screen-after-10|20704|0.999002|99.836492|
|screen-after-11|19746|0.998989|99.83752|
|screen-after-12|20712|0.998941|99.836074|
|screen-after-16|17550|0.998514|99.829918|
|screen-after-2|30773|0.999172|99.835162|
|screen-after-24|16058|0.997532|99.831299|
|screen-after-3|30856|0.999078|99.837127|
|screen-after-36|14468|0.996451|99.831121|
|screen-after-4|32397|0.999178|99.836864|
|screen-after-5|30613|0.99916|99.836917|
|screen-after-6|28776|0.99919|99.835807|
|screen-after-64|12115|0.991241|99.793251|
|screen-after-7|28678|0.999167|99.8372|
|screen-after-8|23685|0.999229|99.838893|
|screen-after-9|21234|0.998968|99.838363|
|screen-after-92|10340|0.986084|99.739401|
|screen-after-t1|23340|0.998358|99.838913|
|screen-after-t14|16680|0.998397|99.842043|
|screen-after-t2|22289|0.998583|99.835162|
|screen-after-t3|21594|0.998568|99.837127|
|screen-after-t4|22531|0.99866|99.836864|
|screen-after-t5|22682|0.998564|99.836917|
|screen-after-t6|20165|0.998646|99.835807|
|screen-after-t7|18788|0.998865|99.8372|
|screen-after-t8|19535|0.998874|99.838893|
|screen-before-1|30548|0.998751|99.838913|
|screen-before-10|23272|0.998876|99.836438|
|screen-before-11|22959|0.998847|99.83589|
|screen-before-12|21833|0.998813|99.832174|
|screen-before-16|18360|0.998403|99.835027|
|screen-before-2|30652|0.999134|99.835162|
|screen-before-24|16187|0.997267|99.825801|
|screen-before-36|14390|0.9963|99.831006|
|screen-before-5|30855|0.999131|99.836917|
|screen-before-64|12093|0.991341|99.775125|
|screen-before-8|29869|0.999133|99.83745|
|screen-before-9|23108|0.998837|99.840139|
|screen-before-92|11104|0.986292|99.749907|
|screen-pan-36|14264|0.996363|99.831006|
|screen-pan-64|12255|0.991747|99.775125|
|screen-pan-92|10682|0.985605|99.749907|
|screen-ref|10849|0.999086|99.839285|
|screen-sharp-10|21129|0.99884|99.833907|
|screen-sharp-11|21627|0.998755|99.835793|
|screen-sharp-12|20483|0.998809|99.832872|
|screen-sharp-13|18891|0.998806|99.833548|
|screen-sharp-14|18632|0.998654|99.841477|
|screen-sharp-15|18223|0.998607|99.837367|
|screen-sharp-8|24659|0.999119|99.835835|
|screen-sharp-9|21686|0.998868|99.836539|

</details>
