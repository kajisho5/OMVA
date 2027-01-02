# OMVA フィルタ仕様書 v0.1 ドラフト

作成日 2027-01-02。フィルタは、convert がエンコードするときに、画像と音声のサンプルを変える（convert-spec.md）。この仕様書は、要求での書き方、動画のサンプルに対する意味、始まりと終わりを定める。エラーコードは OMVA エラー分類レジストリ 0.13 のもの。

状態：ドラフト。リファレンス実装：`src/filters/recipe.rs` と `src/filters_sound/recipe.rs`（要求・時刻・色）、`src/filters/` と `src/filters_sound/`（フィルタ本体）。

## 1. インターフェース

```
convert <input> --output <path> [--filter "<name> [<argument>=<value> ...]" ...]
                                [--sound-filter "<name> [<argument>=<value> ...]" ...]
convert --list-filters
```

- どちらのオプションも64回まで指定できる。フィルタは書いた順に働く
- 空白を含む値は二重引用符で囲む：`--filter 'overlay input="my logo.png" x=20 y=20'`
- `from` と `to` は、動画の中の時刻（秒）。すべてのフィルタにある。`from` 以後、`to` より前に表示される画像を変える（既定はすべて）。音声については §5
- `--list-filters` は、すべてのフィルタの名前・説明・引数を、型・範囲・既定値とともに JSON で出力する。要求を組み立てるプログラムに必要な情報は、これだけでそろう
- フィルタだけでも1つの変更になる。`--filter` だけの要求も有効。画像は `--qp`、音声は `--sound-bit-rate` でエンコードし直す
- 名前・引数・値の誤りは、何かを書き出す前に invalid_argument / invalid_filter とする。メッセージで正しい書き方を示す。値を範囲内へ勝手に直すことはない

## 2. 処理の順序

画像はデコードし、正しい向きに直し、要求どおりに切り抜き・拡大縮小・配置を行う（convert-spec.md §5）。フィルタはその後の画像に働く。だから、フィルタの位置と大きさは、表示されるときの出力のものになる。字幕は最後に描き、フィルタは字幕を変えない。

音声はデコードし、フィルタを通し、その後で音量を変える。`--loudness` は、フィルタの後の音についての値。レポートの `input_lufs` と `input_true_peak_dbtp` は、フィルタの前の値。

## 3. 画像のフィルタ

| 名前 | 引数 | 働き | ffmpeg では |
|---|---|---|---|
| **重ねる** | | | |
| `overlay` | `input`（必須）、`x`、`y`、`opacity`、`mode` | ファイルの画像を、透明部分も含めて動画の上に重ねる。`x` と `y` は画像の左上の位置で、負の値も使える。`mode`：normal、multiply、screen、difference、darken、lighten | `overlay` |
| `chroma_key` | `input`（必須）、`red`、`green`、`blue`、`inner`、`outer`、`spill` | 動画のうち指定した色（既定は緑）の部分に、ファイルの画像を背景として入れる。画像は動画と同じ大きさにする | `chromakey`, `colorkey` |
| `despill` | `red`、`green`、`blue`、`spill` | 背景の色の映り込みを取り除く | `despill` |
| `fade_in`, `fade_out` | `length`（必須）、`red`、`green`、`blue` | 動画が色（既定は黒）から現れる、または色に変わっていく。その前と後は、その色のままになる | `fade` |
| `fade` | `amount`、`red`、`green`、`blue` | 一定の割合で色を混ぜる |  |
| `grid`, `border` | `step_x`、`step_y`、`thickness`、`red`、`green`、`blue` | 等間隔の線、または画像の周りの枠を引く（既定は白） | `drawgrid` |
| **色と明るさ** | | | |
| `brightness`, `contrast`, `gamma`, `saturation` | `offset`、`factor`、`gamma`、`factor` | `brightness` は値を足し、`contrast` は中央を基準に広げる | `eq` |
| `levels`, `curve` | `black`、`white`、`low`、`high`、`points` | `points` は `0:0,0.5:0.7,1:1` のような組で、間は直線でつなぐ | `colorlevels`, `curves` |
| `mixer`, `balance` | `m00` から `m22`、`red`、`green`、`blue` | 3色から各色を作る、または色ごとに値を足す | `colorchannelmixer` |
| `hue`, `vibrance`, `temperature`, `exposure` | `angle`、`amount`、`temperature`（ケルビン）、`stops` | 色相を回す、弱い色を強める、暖かい色・冷たい色にする、明るく・暗くする | `hue`, `vibrance`, `colortemperature`, `exposure` |
| `lut` | `file`（必須） | カメラやカラーグレーディング用ソフトが書き出す、Adobeの形式（`.cube`）の色変換テーブル。1次元と3次元に対応。3次元の補間には四面体を使う | `lut1d`, `lut3d` |
| `keep_hsv`, `keep_luma`, `monochrome`, `pseudocolor`, `stretch` |  | 指定した色や明るさだけ色を残す、色をなくす、明るさを色で表す、色ごとに全範囲へ広げる | `hsvhold` |
| **くっきり・ぼかし・ノイズ** | | | |
| `box_blur`, `gaussian_blur`, `miniature` | `radius`、`radius`、`sigma`、`first`、`last`、`falloff`、`radius` | `miniature` は帯の部分だけくっきり残す | `avgblur`, `boxblur`, `gblur` |
| `sharpen`, `convolve`, `sobel`, `dilate`, `erode`, `median` | `radius`、`sigma`、`gain`、`kernel`（9つの数） | 輪郭の強調と抽出、9つのサンプルの最大・最小・中央値 | `unsharp`, `convolution`, `sobel`, `dilation`, `erosion`, `median` |
| `denoise`, `bilateral`, `non_local_means`, `bm3d`, `haar`, `dct`, `deband`, `deblock` | 一覧を参照 | ノイズを減らす、色の段差をなめらかにする、ブロックの境目を目立たなくする。`bm3d`・`haar`・`dct` はとても小さいブロックで計算し、細かいノイズだけを取り除く | `bilateral`, `nlmeans`, `deblock` |
| `remove_logo` | `x`、`y`、`width`、`height` | 長方形の中を、周りのサンプルから計算して埋める | `delogo` |
| `noise` | `amplitude` (0 to 255)、`seed` | 画像ごとに違うノイズを加える。同じ `seed` なら同じ動画になる | `noise` |
| **形** | | | |
| `rotate`, `zoom`, `shear`, `scroll`, `lens`, `perspective` | 一覧を参照 | 中心を基準に変形する。`rotate` と `perspective` は空いた所を色（既定は黒）で埋め、`scroll` は反対側から現れ、ほかは端のサンプルを繰り返す | `rotate`, `shear`, `scroll`, `lenscorrection`, `perspective` |
| `vignette`, `mosaic` | `amount`、`red`、`green`、`blue`、`size` | 周辺を暗くする、正方形ごとに1色にする | `vignette`, `pixelize` |

最後の列は、同じ目的を持つ ffmpeg のフィルタ。引数の名前は違い、定義が違うものもある。

## 4. 画像のサンプル

- 色と形のフィルタは、16ビットの R・G・B で計算する。0 が黒、最大値が動画の白になる。行列と範囲は動画に書いてあるものを使う。ファイル（`colr`）とストリームで違うときは、再生ソフトと同じくファイルのほうを使う。どちらにも書いていなければ convert の仮定に従う（convert-spec.md §5.3）。BT.709・BT.601・BT.2020 以外の行列は unsupported_format / unsupported_color_matrix とする
- ノイズとブロックのフィルタ、`median`、`monochrome`、`remove_logo` は、Y・Cb・Cr のサンプルをそのまま計算する
- **フィルタが変えないサンプルは、1ビットも変わらない**。R・G・B に変換して戻すだけでは何も変わらない。Y は1画素、Cb と Cr は4画素に対応し、そのどれかが変わったときだけ計算し直す
- 各画素は、いちばん近い Cb と Cr を使う。フィルタで画像を拡大すると、色の境目に2画素の段が見えることがある
- フィルタが画素を変えるとき、白より明るい値と黒より暗い値は切り捨てる
- ハイダイナミックレンジ（PQ・HLG）の動画は受け付けない。同じ数値でも意味が違うため
- `--rate` で同じ画像を何度も表示するときは、表示する時刻ごとにフィルタをかける。フェードが途中で止まらないようにするため

## 5. 音声のフィルタ

| 名前 | 引数 | 働き | ffmpeg では |
|---|---|---|---|
| `mix` | `input`（必須）、`gain`（dB） | 別のファイルの音声を足す。`from` の時刻に始まり、そのファイルの終わり・`to`・動画の音声の終わりのうち、いちばん早い時刻に終わる。サンプルレートは合わせ、1チャンネルは2つに広げ、2チャンネルは平均して1つにする | `amix` |
| `fade_in`, `fade_out` | `length`（必須） | 無音から一定の割合で大きくする、または無音へ小さくする | `afade` |
| `highpass`, `lowpass`, `low_shelf`, `high_shelf`, `peak_eq`, `graphic`, `iir` | `hz`、`q`、`gain`、`bands`、`b0` から `a2` | イコライザ | `highpass`, `lowpass`, `bass`, `lowshelf`, `treble`, `highshelf`, `equalizer`, `biquad` |
| `compressor`, `gate`, `deesser`, `multiband`, `dynamic`, `auto_gain`, `soft_clip` | 一覧を参照 | 大きい音を抑える、小さい音を消す、サ行の刺さる音を抑える、など | `acompressor`, `agate`, `deesser`, `asoftclip` |
| `tremolo`, `vibrato`, `chorus`, `flanger`, `phaser`, `echo`, `delay`, `excite`, `pitch` | `hz`、`depth`、`milliseconds` （`echo` と `delay` では必須） | 効果をかける。`echo` と `delay` が終わりより後に加える音は入らない | `tremolo`, `vibrato`, `chorus`, `flanger`, `aphaser` |
| `headphones`, `pan`, `width` | `mix`、`position`、`width` | 2チャンネルの音声に使う | `crossfeed`, `extrastereo` |
| `declick`, `declip`, `deemphasis`, `fir` | `limit`、`max_run`、`taps` | 1サンプルだけの雑音、短い音割れ、初期のCDの周波数特性、自分で決めた係数 |  |

- **フィルタは、音声を画像に対してずらさず、長さもチャンネル数も変えない。** 変えてしまうフィルタは一覧に入れない
- 途中から始まる、または途中で終わるフィルタは、5ミリ秒かけて切り替わる。切り替えの雑音を出さないため。`mix` とフェードは、指定した時刻ちょうどに始まり、終わる
- 動画の音声が `mix` より後に始まるときは、2つ目の音声のうちそれより前の部分を入れず、残りを正しい時刻で鳴らす。2つ目の音声の途中にある休みもそのまま残す。`vibrato` は音を最大で 6ミリ秒 × `depth` 遅らせる
- `declip` が直せない音割れを断るのは、指定した時刻の中だけ
- フィルタの後の音は、最大値を超えることがある。`--gain`、`--loudness`、または `--true-peak` と `--limiter` で余裕を作らない限り、verification_failed / target_unreachable とする。何も言わずに波形を切ることはない
- `mix` は、loudness と decode が読めるものを読む。WAV・MP3・FLAC・AAC と動画の音声で、1または2チャンネル

## 6. 処理の前の確認

- 指定した時刻の中に画像や音声が1つもないフィルタは invalid_filter とする。動画より長いフェード、動画の外に完全にはみ出す画像、大きさの違う背景も同じ。`remove_logo` の位置、`perspective` の変形、`bm3d` の画像の大きさ（4 Mi 画素まで）が、この大きさの画像では成り立たないときも同じ。どれも、最初の画像を圧縮する前に分かる
- `input` と `file` のファイルは、処理の前に読む。出力をそのどれかと同じにはできない：io_error / output_is_input

## 7. レポート

`pictures` と `sound` の `filters` は、働いた順の名前、または `null`。検証は convert のもの（convert-spec.md §8）で、エンコーダに渡したものがファイルに入っていることを確かめる。フィルタの計算が正しいことは §8 で確かめるもので、1回ごとの実行では確かめない。

## 8. 適合性

- `tests/filters/run_tests.py` は、結果を、定義から計算できる値と比べる。3つの行列と2つの範囲での単色の画像の色、フィルタが変える最初と最後の画像の番号、イコライザとフェードの後の音の大きさ、クリック音の位置。ffmpeg 9.1 が同じ定義を持つフィルタは、ffmpeg とも比べる。一覧にあるフィルタはすべて、一覧に書いてある値で1回ずつ実行する
- `tests/filters-video`、`tests/filters-sound`、`tests/filter-*` は、フィルタ本体を確かめる
- 単体テストで、何も変えないときにサンプルが変わらないことを、4つの行列、2つの範囲、奇数の大きさで確かめる

## 9. OMVA が劣る点

1. 遅い。1080p の1秒で、色と形のフィルタは、フィルタなしより約1.5秒長くかかる。ffmpeg は0.1秒（4コア）。`balance`・`brightness`・`contrast`・`curve`・`exposure`・`gamma`・`levels` は0.2秒で済む。`non_local_means` は `nlmeans` より速い（20秒と31秒）
2. 時間を変えるフィルタ（速度、逆再生、中間の画像、インターレース解除）、2つの動画を並べる・切り替え効果でつなぐフィルタ、何もないところから画像を作るフィルタはない
3. `overlay` と `chroma_key` が受け取るのは1枚の画像で、2つ目の動画ではない
4. `deband`・`declick`・`declip`・`bm3d`・`dct` は、ffmpeg のものよりブロックがずっと小さいか、方法が単純で、置き換えにはならない。OMVA が持つ ffmpeg の機能の数には入れていない
5. 引数は固定の値だけ。ffmpeg は画像ごとに計算できる
6. 3チャンネル以上の音声は convert が受け付けない

## 変更履歴

- v0.1 (2027-01-02)：最初のバージョン
