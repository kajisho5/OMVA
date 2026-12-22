# OMVA decode 契約仕様

| 項目 | 内容 |
|---|---|
| 文書名 | OMVA decode 契約仕様 |
| 版 | 0.3-draft（2026-12-23） |
| 状態 | **ドラフト・未公開**。参照実装は既に存在し、本仕様はその現行挙動を書き起こしたものである（仕様が先行した probe 等とは成り立ちが逆である）。Fable レビュー（2026-12-07）指摘 #2「音声デコード部品の契約仕様が存在しないのに、3仕様が規範として参照している」への対応として起草した |
| 参照実装 | kajisho5/OMVA の decode（パッケージ版 0.1.0、Rust、外部クレートゼロ）。AAC-LC デコーダ（decode v1）と MP3 デコーダ（decode v2）を1つのバイナリに統合したもの。本仕様の記述は参照実装のソースと実バイナリでの検証に基づく |
| 一次規格への参照 | ISO/IEC 14496-12（ISO BMFF、MP4/MOV の構造）、ISO/IEC 14496-3（MPEG-4 Audio、AAC のビットストリームと AudioSpecificConfig）、ISO/IEC 11172-3 / 13818-3（MPEG Audio、Layer III のフレーム構造）、RIFF/WAVE 形式（Microsoft、WAVE Format 仕様。出力形式として参照） |

## 1. この仕様の位置づけ

- OMVA の仕様として公開するのは「部品の契約」である（全体設計 §8）。decode の契約とは: **何を受け付け（入力）、何を返すか（出力 WAV とレポート）、どう失敗するか（エラー）** の3点の約束を指す。実装方法（言語、内部の処理手順そのもの）は契約に含めない。ただし判定手順やフィールドの導出方法は「同じ入力に同じ出力を返す」ことを保証するために必要な範囲で本仕様が規定する
- decode の責任は「圧縮音声を PCM の WAV に戻す」ことに限る。loudness / silence は圧縮音声を直接受けず、本部品の出力 WAV を入力とする（loudness 仕様 §3、silence 仕様 §3）。analyze は「decode と同一のデコード」を前提に測定値を定義する（analyze 仕様 §7.2）。本仕様はその3仕様が規範として参照する前提をここで定義する
- 適合の名乗り: この仕様の版に適合する実装は「OMVA decode 仕様 (版) 適合」を名乗れる。適合の判定方法は §12。ただし §12 の波形基準は誤差ベースであり、出力のバイト一致は適合条件に含めない（§14-1）
- 「正しさ」の最終根拠は一次規格と本仕様の定義であり、ffmpeg の出力との一致ではない。一致確認は移行期の検証手段にすぎない（全体設計 §8「意味論の独立」）
- 規範表現: 本仕様で「**なければならない**」「**してはならない**」と書いた規定は適合の必須条件である。「**出力される**」「**省略される**」は適合実装の観測可能な挙動を定義する。「現行の参照実装では〜」と書いた箇所は情報提供であり、規定ではない
- 本仕様は参照実装の現行挙動を正として書き起こした。家族の他部品の流儀と食い違う箇所は、実装を正とした上で §13「実装との差異」に集約して記録する

## 2. インターフェース

### 2.1 起動形式

```
decode [--format <形式>] [--overwrite] [--track <n>] <入力ファイル> --output <出力パス>
```

- `--format` は `json` / `xml` / `csv` のいずれか（大文字小文字を区別する）。省略時は `json`
- `--output` は必須であり、出力 WAV のパスを指定する。`--output <値>` と `--output=<値>` の両形式を認める
- `--track` は音声トラックの選択であり、音声トラックの中での順番（1始まり）を指定する。省略時は `1`。`--track <値>` と `--track=<値>` の両形式を認める。値の解釈は §2.2 の条件4による
- `--overwrite` は出力ファイルが既に存在する場合の上書きを許可するフラグである
- `--format` / `--track` / `--output` は複数回指定でき、その場合は**最後の指定**が有効になる。オプションと位置引数の順序は自由である
- 位置引数（入力ファイルパス）はちょうど1個でなければならない

### 2.2 引数の構文ミス（usage エラー）

次のいずれかに該当する場合、実装は usage エラーとし、標準エラーに `Usage: decode [--format json|xml|csv] [--overwrite] [--track <n>] <input> --output <path>` の1行だけを書いて終了コード **2** で終了しなければならない。構造化エラー（§10）は返さず、標準出力には何も書かない。

1. 位置引数が無い、または2個以上ある
2. `--output` が無い、または `--output` の値が後続引数として与えられていない（引数列の末尾にある）
3. `--format` の値が後続引数として与えられていない、または値が `json` / `xml` / `csv` のいずれでもない（空文字列を含む）
4. `--track` の値が後続引数として与えられていない、または値が符号なし整数として解釈できない（負数・小数・非数値文字列を含む。したがって `--track 0` は usage エラーではなく §4.3 の track_out_of_range になる）
5. `--format` / `--overwrite` / `--track` / `--output` のいずれでもない、`--` で始まる引数がある（したがって `--` で始まるファイル名は指定できない。`-` 1つで始まる引数は位置引数として扱われる）

### 2.3 終了コードと出力先

| 状況 | 終了コード | 標準出力 | 標準エラー |
|---|---|---|---|
| 成功 | 0 | §9 のレポート | 何も書かない |
| 処理の失敗 | 1 | 何も書かない | §10 の構造化エラー（JSON 1行） |
| 引数の構文ミス | 2 | 何も書かない | usage の1行 |

### 2.4 事前チェックの順序

引数の解釈が成功した後、実装は次のチェックを**この順序で**行わなければならない。前のチェックに該当した場合は後のチェックを行わず、そのエラーで終了する。

1. **output_is_input**: 出力パスと入力パスが一致する（§10）。パスの比較は、相対パスをカレントディレクトリと結合して絶対パス化した文字列の一致による。シンボリックリンクの解決はしない
2. **output_exists**: 出力パスにファイルが存在し、`--overwrite` が無い
3. **unsupported_output**: 出力パスが `.wav` で終わらない（大文字小文字を区別しない）
4. **入力の読み込み**: 入力ファイル全体を読み込む。失敗は全て io_error / read_failed になる（§10、§13-1）

この順序のため、入力ファイルが存在しない場合でも、出力側の問題（1〜3）が先に報告されることがある。

### 2.5 決定性と環境依存

- 同一の入力ファイル内容と同一の引数に対しては、出力 WAV はバイト単位で同一でなければならない。レポートは、入出力パス（引数で与えられた文字列そのものを含む）を除き同一でなければならない
- 処理に時刻・乱数（OS 由来）・ネットワークを使ってはならない。PNS（§5.2）で使う乱数はチャンネルごとに固定された種からの決定的な生成であり、この規定に反しない
- **外部プロセスの依存**: 入口・出口の検証（§8）のために、実装は同梱の probe バイナリを起動する。probe の探索順は「decode の実行ファイルと同ディレクトリの `probe`（Windows では `probe.exe`）→ PATH 上の `probe`」である。probe が起動できない場合は verification_failed / probe_unavailable になる。probe 部品自体は外部プロセスを起動しない（probe 仕様 §2.4）が、decode は家族部品を組み合わせる側であり、この依存は契約に含まれる
- 入力ファイルは全体を読み込んでから処理する

### 2.6 テレメトリ

- 本部品は OMVA テレメトリの記録対象である。ツール名は `decode` とし、記録項目・有効化条件（環境変数 `OMVA_USAGE_LOG`）は OMVA 共通のテレメトリ規則に従う（本仕様では再定義しない）
- 参考（現行の共通実装の挙動）: 記録されるのはツール名・版・成否・失敗の分類（kind = エラーカテゴリ、reason = エラーコード）・使ったオプション名（`--format` / `--output` / `--overwrite` / `--track` のうち実際に渡されたもの）・所要時間のみであり、ファイルパスや引数の値は記録されない。usage エラーの場合は kind が `usage` として記録される。記録の失敗は本処理の結果・終了コードに影響しない

## 3. 形式の判定と経路選択

§3、§4、§6 が入力の読み方について probe 仕様を参照する箇所は、decode がムービーモデルで入力を読むようになるまで（probe はバージョン 0.3 からそうしている。movie-model-spec.md §12-1）、そのバージョン **0.2** を指す。サンプルエントリ（§4.2）は、現行バージョンの規則で読む。decode が実行時に probe から得る値（§8、§9）は、現行バージョンが報告する値である。

入力の形式は、次の手順を**この順序で**適用して判定しなければならない（§2.4 の読み込みの後）。

1. **MP3 経路**: 次のいずれかに該当すれば MP3 経路（§6）に入る
   - ファイル長が10バイト以上で、先頭3バイトが `ID3`、バイト 3・4 がいずれも 0xFF でなく、バイト 6〜9 が全て 0x80 未満である（ID3v2 ヘッダの形をしている）
   - 先頭4バイトが §6.2 の Layer III ヘッダとして成立する
   - 先頭4バイトが Layer I または Layer II のヘッダである（この場合は MP3 経路に入った上で §6.2 の unsupported_format になる）
2. **MP4 経路**: probe 仕様 §3 第3段と同一のボックス走査（既知のボックス種別の集合・最大8個・サイズ解釈）で「既知のボックス」が見つかれば ISO BMFF として MP4 経路（§4）に入る
3. いずれにも該当しなければ、unsupported_format / unsupported_format エラーになる

判定の境界条件:

- 判定はファイルの内容だけで行い、拡張子は使わない
- **WAV ファイルは対象外**であり、unsupported_format になる（decode は PCM を入力に取らない）
- ADTS 形式の生 AAC、MKV 等の他コンテナは対象外であり、unsupported_format になる
- MP3 経路が先に判定されるため、ID3 ヘッダで始まる MP4 系ファイルは MP3 経路に入り、invalid_data 等で失敗しうる

## 4. ISO BMFF 経路（MP4 / MOV / M4A）

### 4.1 コンテナ解析

- ボックス解析の一般規則は probe 仕様 §5.1 と同一である（サイズ 1 = 64ビットサイズ、サイズ 0 = 範囲終端まで、サイズがヘッダ未満なら invalid_header、終端超過は truncated、解析が降下するボックスはトップレベル・`moov`・`trak`・`mdia`・`minf`・`stbl`・`edts` に限る）
- トップレベルに `moov` が無ければ unsupported_format / unsupported_format になる（probe 仕様では missing_required_box である点が異なる。§13-2）
- `moov` の直下の `mvhd` が無ければ corrupt_file / missing_required_box になる
- `moov` の直下にある全ての `trak` を出現順に処理する。`mdia` が無い trak と、`hdlr` が無い trak は、エラーにせず黙って飛ばす
- ハンドラ種別が `soun` でない trak は対象外であり、黙って飛ばす。**映像・字幕・データトラックが存在してもエラーにはならない**（デコード対象は音声だけであり、他トラックはレポートの input.streams の総数にだけ現れる）
- `soun` trak では、`mdhd` / `minf` / `stbl` / `stsd` / `stsz` / `stsc` / `stco` または `co64` のいずれかが欠ければ corrupt_file / missing_required_box になる
- `stsd` は最初のエントリだけを使う。エントリが1つも無ければ corrupt_file / invalid_header になる
- サンプル列は `stsz`（個別サイズ列。固定サイズ形式を含む）・`stsc`・`stco` / `co64` から全サンプルのバイト範囲を構築して切り出す。サンプルの範囲がファイルの終端を超えれば corrupt_file / truncated になる。`stsc` の不整合（first_chunk の範囲外・順序の乱れ等）は corrupt_file / invalid_header になる

### 4.2 コーデック名の決定

- 音声トラックのコーデック名は、stsd 最初のエントリの fourcc から次の対応で決まる: `mp4a` → `aac`、`ac-3` → `ac3`、`ec-3` → `eac3`、`alac` → `alac`、`Opus` / `opus` → `opus`、`twos` / `sowt` → `pcm`、それ以外は fourcc を文字列化したもの（印字可能 ASCII と空白以外は `?` に置き換える）
- probe 仕様 §5.4 の esds による解決（objectTypeIndication 0x6B / 0x69 なら `mp3`）は、decode のコーデック名決定では**行わない**。`mp4a` は常時 `aac` とし、objectTypeIndication は §4.3 の判定のために別途保持する
- fourcc が `mp4a` の場合、probe 仕様 §5.4 の規則でボックス `esds` を探し、objectTypeIndication と AudioSpecificConfig（ASC）を読む。この規則は QuickTime（MOV）のエントリも対象にしている。esds が無い・読めない場合は ASC は空になる（§4.3 の missing_decoder_config につながる）。出力とレポートの sample_rate / channels は、エントリではなく ASC から得る（§5.1）

### 4.3 トラックの選択とコーデック判定

解析の後、実装は次の判定を**この順序で**行わなければならない。

1. 音声トラックが1つも無ければ unsupported_format / no_audio_track になる
2. `--track` の値（既定 1）が 1 〜 音声トラック数の範囲外であれば invalid_argument / track_out_of_range になる（メッセージには有効範囲が含まれる）
3. 選択されたトラックのコーデック名が `aac` でなければ unsupported_format / unsupported_codec になる
4. objectTypeIndication が存在し、0x40 でなければ unsupported_format / unsupported_codec になる
5. ASC が空であれば unsupported_format / missing_decoder_config になる

選択されなかった音声トラックは、コーデックが未対応でもエラーにならない（数だけがレポートの decode.audio_tracks に現れる）。

## 5. AAC-LC デコード（MP4 経路の復号）

### 5.1 AudioSpecificConfig の解釈

ASC は ISO/IEC 14496-3 の AudioSpecificConfig として次の規則で解釈しなければならない。

- **audioObjectType**: 先頭5ビット。値が 31 の場合は続く6ビットを加えて 32 + 値とする。**2（AAC-LC）でなければ** unsupported_format / unsupported_profile になる（HE-AAC の 5、AAC-LD 等は全て対象外）
- **samplingFrequencyIndex**: 4ビット。0〜11 は次の表のサンプルレートに対応する。15 の場合は続く24ビットが明示サンプルレートであり、表に無い値であれば unsupported_format / unsupported_sample_rate になる。12〜14 であれば unsupported_format / unsupported_sample_rate になる

| index | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Hz | 96000 | 88200 | 64000 | 48000 | 44100 | 32000 | 24000 | 22050 | 16000 | 12000 | 11025 | 8000 |

- **channelConfiguration**: 4ビット。**1（モノラル）または 2（ステレオ）でなければ** unsupported_format / unsupported_channel_config になる（0 = PCE 依存、3 以上の多チャンネル構成は全て対象外）
- **GASpecificConfig**: frameLengthFlag が 1（960サンプルフレーム）であれば unsupported_format / unsupported_frame_length になる。dependsOnCoreCoder が 1 の場合は続く14ビットを読み飛ばす。extensionFlag は読むが解釈しない
- ASC のビット読みがデータの末尾を超えた場合は corrupt_file / truncated になる

### 5.2 ビットストリーム要素の対応範囲

各サンプル（アクセスユニット）は raw_data_block として、要素を順に処理する。

| 要素 | ID | 扱い |
|---|---|---|
| SCE（single_channel_element） | 0 | 復号する |
| CPE（channel_pair_element） | 1 | 復号する（MS ステレオ・intensity ステレオを含む） |
| CCE（coupling_channel_element） | 2 | unsupported_format / unsupported_element |
| LFE（lfe_channel_element） | 3 | unsupported_format / unsupported_element |
| DSE（data_stream_element） | 4 | 読み飛ばす |
| PCE（program_config_element） | 5 | unsupported_format / unsupported_element |
| FIL（fill_element） | 6 | 拡張ペイロードを読み飛ばす。ただし拡張タイプ 13 / 14（SBR）が現れた場合は unsupported_format / unsupported_extension |
| END | 7 | そのアクセスユニットを終了する |

- アクセスユニット内の要素で消費したチャンネル数の合計が、ASC の channels と一致しなければ corrupt_file / invalid_bitstream になる。未知の要素 ID も invalid_bitstream になる
- 残りのビットが3未満になった場合は、そのアクセスユニットは終了したものとして扱う（エラーにしない）
- ICS の中で、predictor_present が立っていれば unsupported_format / unsupported_prediction、gain_control_present が立っていれば unsupported_format / unsupported_gain_control になる
- 対応するツールは MS ステレオ、intensity ステレオ、TNS、PNS（コードブック 13）である。PNS のノイズ生成は決定的でなければならない。現行の参照実装では、チャンネル c の種を 1 + c とする線形合同法（x ← 1664525x + 1013904223、値は ((x >> 8) & 0xFFFF) / 32768 − 1）で生成し、バンドの目標エネルギーに正規化する。他デコーダとサンプル単位で一致しないことは §12 の適合基準（エネルギー比較）の前提である
- **ジョイントステレオ**: 共通の窓を持つ CPE（common_window = 1）では、窓グループごと・スケールファクタバンドごとに、次の規則のうちちょうど1つを、TNS とフィルタバンクより前に適用しなければならない。ms_mask_present が 2 のバンドと、ms_mask_present が 1 で ms_used が立っているバンドを「指定あり」と呼ぶ
  - **intensity**: 右チャンネルのコードブックが 15 か 14 の場合。15 なら R = L × 0.5^(position / 4)、14 ならその符号を反転した値とする。position は、スケールファクタのデータがそのバンドに与える累積値である。ms_mask_present が 1 で ms_used が立っている場合は符号を反転するが、ms_mask_present が 2 の場合は反転しない。左チャンネルがノイズで符号化されている場合にも適用する
  - **ノイズの共有**: 指定ありで、両チャンネルのコードブックが 13 の場合。両チャンネルで同じ乱数値を使い、エネルギーはチャンネルごとの値に合わせる
  - **MS**: 指定ありで、両チャンネルのコードブックが 0〜11 の場合。L = M + S、R = M − S とする。M と S は、ビットストリームが左と右のチャンネルとして持つ値である。コードブック 0 は全てが 0 のスペクトルを表し、これを理由にバンドを除外してはならない。エンコーダは、両チャンネルが同じ信号のときに S をコードブック 0 で書く。その結果は、両チャンネルとも同じ信号になる
  - それ以外は、各チャンネルの値をそのまま使う。指定ありのバンドで、片方のチャンネルだけがノイズの場合も同じである
- ms_mask_present が 3 の場合と、共通の窓を持つ CPE の右チャンネル以外にコードブック 14・15 が現れた場合は、corrupt_file / invalid_bitstream になる
- ハフマン復号・逆量子化・IMDCT・フィルタバンクの定義そのものは ISO/IEC 14496-3 に従う。本仕様は内部演算の精度（参照実装では主として f32、IMDCT の FFT は f64）を適合条件にしない（§14-1）

### 5.3 フレーム処理と提示範囲

- 選択トラックの全サンプルを出現順に復号する。1フレームは 1024 サンプル/チャンネルである（frameLengthFlag = 0 の場合のみが対象。§5.1）。フレームは隙間なく並べるので、チャンネルあたり N = フレーム数 × 1024 サンプルになる。`stts` の最後以外のデルタは使わない。したがって、デルタがフレームの長さと違っていても、サンプルを落としたり挿入したりしない
- **出力するのは、ファイルが提示する部分だけである**。エンコーダは、音声の前に余分なサンプル（priming）を置き、最後のフレームを埋める。音声がどこにあるかは、コンテナが示す。以下の計算は全て整数演算による。mdhd_timescale が 0 の場合は 1 として扱う
- **メディアの終わり（L）**: `stts` のデルタの合計がメディアの長さである。したがって、最後のサンプルがフレームより短ければ、メディアはそのフレームの途中で終わる。最後のサンプルのデルタを d とすると、d > 0 かつ (d + 1) × sample_rate ≤ 1024 × mdhd_timescale のとき、つまり最後のサンプルがメディアの時間単位で1単位以上短いとき、L = N − 1024 + round(d × sample_rate / mdhd_timescale) とする。それ以外は全て L = N とする。フレームと同じ長さ、デルタが 0、フレームより長いデルタ、`stts` が無い・読めない・最後のサンプルに対応するエントリが無い場合である
- **編集リスト**: `edts` / `elst`（バージョン 0 と 1）のうち、media_time が 0 以上の各エントリが、メディアの1つの部分を提示する。出力は、これらの部分をリストの順につないだものである。そのようなエントリが無ければ、先頭から L サンプルを出力する。各エントリについて:
  - 開始位置 = floor(media_time × sample_rate / mdhd_timescale)。L を上限とする
  - 長さ = round(segment_duration × sample_rate / mvhd_timescale)。ただし、次の場合は L までとする。segment_duration か mvhd_timescale が 0 の場合と、(L − 開始位置) × mvhd_timescale < (segment_duration + 1) × sample_rate の場合、つまり終わりが L を超えるか、L との差がムービーの時間単位で1単位に満たない場合である
- 最後の条件の理由: segment_duration はムービーの時間単位（多くは 1/1000 秒）で数えるので、終わりの位置をそれより細かくは示せない。一方 `stts` は、メディアの時間単位で終わりを示す。例えば 44.1kHz で 54,444 サンプルの音声は、segment_duration では 1234 と書かれる。この値だけに従うと 54,419 サンプルになり、最後の 25 サンプルが失われる
- media_time が負のエントリ（空の編集）は、メディアを提示しない。出力には何も加えず、それが示す遅延も表現しない（§14-8）
- **編集リストを一部だけ適用することはしない**。media_time が 0 以上のエントリの media_rate が 1.0 でない場合、または各部分の長さの合計が L を超える場合は、unsupported_format / unsupported_edit_list になる。`elst` のボックスがエントリ数に対して短すぎる場合は、corrupt_file / truncated になる
- 最初の部分より前にある復号済みサンプルの数を decode.priming_samples に、最後の部分より後ろにある数を decode.trailing_samples に報告する。部分が1つの場合、samples_per_channel + priming_samples + trailing_samples = N になる
- 根拠: ISO/IEC 14496-12 の元になった QuickTime File Format の仕様（2026-12-23 に確認。ISO/IEC 14496-12 の本文は入手できていない）。編集リストは、エンコーダの遅延にも、符号化された音声トラックの末尾の余りのサンプルにも及んではならず、メディアとムービーの時間単位が異なる場合、トラックの長さはサンプル単位で正確でないことがある（[エンコーダの遅延を明示する方法](https://developer.apple.com/documentation/quicktime-file-format/using_track_structures_to_represent_encode_delay_explictly)）。全てのデルタの合計が、トラックのメディアの長さになる（[Time-to-sample atom](https://developer.apple.com/documentation/quicktime-file-format/time-to-sample_atom)）
- **iTunSMPB は読まない**。MP4 のメタデータ（`udta` / `meta`）にあるギャップレス情報は解釈の対象外である。priming とパディングがそこにしか書かれていないファイルでは、どちらも出力に残る（劣る軸として §11 に明記する）
- **ファイルが示していないことは仮定しない**。編集リストが無ければ、出力は復号した最初のサンプルから始まり、priming_samples は 0 になる。遅延が知られているエンコーダでも同じである。FAAC は自分の名前をビットストリームに書き込み、ffmpeg 9.1 はそのようなトラックから 1,024 サンプルを除去する（FAAC 1.30 で実測）
- サンプル数が 0 のトラックについては §14-3

## 6. MP3 デコード（MP3 経路の復号）

### 6.1 タグとフレームの走査

- **ID3v2**: 先頭が `ID3` の場合、先頭10バイトがタグヘッダである。タグサイズはバイト 6〜9 の synchsafe 整数（各バイトの下位7ビット）。バイト 5（フラグ）のビット 0x10 が立っていれば末尾に10バイトのフッタが付く。タグ全体（10 + サイズ + フッタ）を読み飛ばしてからフレーム走査を始める。synchsafe バイトのいずれかが 0x80 以上、またはタグ終端がファイル長を超える場合は unsupported_format / unsupported_format になる
- **ID3v1**: フレーム境界の位置で、残りが128バイト以上あり、その位置が `TAG` で始まる場合は、そこで入力が終わったものとして復号を正常に終える
- **終端の扱い**: 最初のフレームの前に同期が見つからなければ corrupt_file / invalid_data になる。復号の途中で同期を失った場合、残りが全て 0 バイトである場合と、残りが128バイト未満の場合は、黙って終端として扱う。それ以外の場合は corrupt_file / invalid_data になる。フレーム全体がファイル内に収まらなければ corrupt_file / truncated になる
- 復号したフレームが1つも無ければ corrupt_file / invalid_data になる

### 6.2 フレームヘッダの成立条件と対応範囲

フレームヘッダの成立条件（同期ワード、バージョン・レイヤ・ビットレート指標・サンプルレート指標の条件）は probe 仕様 §6.2 と同一である。その上で、decode の対応範囲は次のとおりである。

- **レイヤは Layer III のみ**である。Layer I / Layer II のストリームは unsupported_format / unsupported_format になる（メッセージは「MPEG Layer I/II not supported」）
- **バージョンとサンプルレート**: MPEG-1 は {44100, 48000, 32000}、MPEG-2 は {22050, 24000, 16000}、MPEG-2.5 は {11025, 12000, 8000}（単位 Hz）。フレームあたりサンプル数は MPEG-1 で 1152、それ以外で 576。グラニュル数は MPEG-1 で 2、それ以外で 1
- **ビットレート**: ビットレート指標 0（フリーフォーマット）は成立条件を満たさず非対応である。指標 1〜14 のビットレート表は ISO/IEC 11172-3 / 13818-3 に従う（probe 仕様 §6.3 の Layer III 列）。VBR（フレームごとにビットレートが変わるストリーム）に対応する
- **チャンネル**: チャンネルモードが 3（シングルチャンネル）のとき 1、それ以外のとき 2 である。ジョイントステレオ（モード 1）の MS / intensity 処理に対応する
- **CRC**: protection_bit が 0 のフレームでは、ヘッダ直後の2バイトを CRC として読み飛ばす。CRC の検証はしない
- ビットストリーム内部の値域異常（サイド情報の big_values の範囲外等）は corrupt_file / invalid_data になる。ビット読みがデータの末尾を超えた場合は 0 ビットとして読み進める（AAC 経路の §5.1 とは異なり、MP3 経路の内部リーダは読み越しをエラーにしない）

### 6.3 ストリームパラメータの固定

- バージョン・サンプルレート・チャンネル数は**最初のフレームで固定**される。途中のフレームでいずれかが変われば corrupt_file / invalid_data になる
- ビットレートとパディングビットはフレームごとに変わってよい
- メインデータのリザーバ（main_data_begin による巻き戻し）は、過去のフレームの残余を保持して処理する。保持する残余は最大 511 バイトとする

### 6.4 ギャップレス（Xing / Info / LAME）

- 最初のフレームについて、サイド情報の直後（ヘッダ 4 バイト + CRC があれば 2 バイト + サイド情報）に `Xing` または `Info` ヘッダがあるかを確認する。ある場合、**そのフレームの復号出力（フレームあたりサンプル数ぶん）は音声として数えず丸ごと除去する**
- Xing / Info ヘッダのフィールド（フレーム数・バイト数・TOC・品質指標）を順に読み飛ばした直後に、識別子が `LAME` / `Lavf` / `Lavc` のいずれかで始まるタグがあれば、そのオフセット 21〜23 の3バイトからエンコーダ遅延とパディングを読む: 遅延 = (b21 << 4) | (b22 >> 4)、パディング = ((b22 & 0xF) << 8) | b23
- 遅延とパディングが読めた場合、先頭からは更に「遅延 + 529」サンプルを、末尾からは「パディング − 529」サンプル（負になる場合は 0）を除去する。529 は合成フィルタバンクの遅延として参照実装が用いる定数である
- 除去の合計（先頭 + 末尾）が総サンプル数以上になる場合は、除去を一切適用せず全サンプルをそのまま出す
- 先頭の除去量の合計はレポートの decode.priming_samples に、末尾の除去量は decode.trailing_samples に報告される
- **iTunSMPB は読まない**。ID3 内の iTunSMPB フレームによるギャップレス情報は解釈の対象外である
- Xing ヘッダのフレーム数・バイト数フィールドは、デコードのサンプル数の導出には使わない（サンプル数は実際の復号で数える。probe 仕様 §6.5 の尺導出とは役割が異なる）

## 7. 出力 WAV

### 7.1 形式

- 出力は 44 バイトの標準ヘッダだけを持つ WAV である（拡張チャンク・fact チャンクは付けない）
- ヘッダの内容: `RIFF` サイズ = 36 + データ長、 `fmt ` チャンクは16バイトで audio_format = 1（PCM）、channels、sample_rate、byte_rate = sample_rate × channels × 2、block_align = channels × 2、bits_per_sample = 16、`data` チャンクにサンプル列が続く
- サンプルは16ビット符号付きリトルエンディアン（pcm_s16le）で、フレームごとに全チャンネルをインターリーブする

### 7.2 量子化

内部 PCM はチャンネルごとの f32 列である。出力への変換は、サンプル x ごとに次の規則で行わなければならない。

1. x を [-1.0, 1.0] の範囲にクランプする
2. s = round(x × 32767.0) とする。round は「0.5 は絶対値が増える向きに丸める」（round half away from zero。参照実装の Rust f32::round の意味論）
3. s を i16 として書き出す

したがって出力値の範囲は -32767 〜 32767 であり、**-32768 は現れない**。レポートの decode.peak_abs / decode.rms（§9）は量子化前の f32 から計算する。

### 7.3 書き出し手順と失敗時の扱い

- 実装は、出力パスに `.part` を付けた一時ファイルに WAV 全体を書いてから §8 の検証を行い、**検証に成功した場合に限り**、既存の出力ファイル（あれば）を除去して一時ファイルを出力パスへ rename しなければならない
- 検証を含むいずれかの段階で失敗した場合は、一時ファイルだけを削除し、出力パスの既存ファイルは変更してはならない（`--overwrite` を指定した場合でも、検証が終わるまでは元のファイルが残る）
- 一時ファイルの書き込み・既存出力の除去・rename の失敗は io_error / write_failed になる
- 一時ファイルと同名のファイルが残っていた場合は、書き込みの前に削除する

## 8. 検証（入口 probe → 実行 → 出口 probe）

全部品共通の流れ（全体設計 §4）に従い、decode は入口と出口で probe を使って実測と突合を行う。probe の起動方法と失敗時の扱いは §2.5 による。

### 8.1 入口

- 入力ファイルに対して probe を実行し、format と streams の実測値（レポートの input 部の出所。§9）を得る
- 選択した音声ストリームに対応する入力ストリームが probe の結果に無ければ verification_failed / selected_audio_stream_missing になる。対応の取り方: AAC 経路では「probe の streams のうち codec_type が audio のものを順に数え、選択した音声トラックの順番（decode.selected_audio_track）と一致するもの」、MP3 経路では「最初の audio ストリーム」
- probe が入力に対して構造化エラーを返した場合は、その category / code を引き継いで失敗する

### 8.2 出口の checks

出力の一時ファイルに対して probe を実行し、次の checks を突合する。checks はレポートにこの順序で現れる。

**AAC 経路**:

| name | expected | actual | ok の条件 |
|---|---|---|---|
| stream_count | 1 | 出力のストリーム数 | 完全一致 |
| stream0.codec_type | `audio` | 出力 streams[0] の codec_type | 完全一致 |
| stream0.sample_rate | 入力の選択ストリームの sample_rate | 出力 streams[0] の sample_rate | 完全一致 |
| stream0.channels | 入力の選択ストリームの channels | 出力 streams[0] の channels | 完全一致 |
| stream0.duration | 入力の選択ストリームの duration | 出力 streams[0] の duration | 差の絶対値 ≤ 0.05 秒 |
| format.duration | 入力の選択ストリームの duration | 出力 format の duration | 差の絶対値 ≤ 0.05 秒 |
| frames_decoded | 入力トラックのサンプル数 | 復号したフレーム数 | 完全一致 |
| pcm_samples | 入力トラックのサンプル数に対して §5.3 が提示するサンプル数 | 実 PCM のチャンネルあたりサンプル数 | 完全一致 |
| output_size | `> 0` | 一時ファイルのバイト数 | 0 より大きい |
| mismatched_samples | `0` | 一時ファイルと復号した PCM の間で対応しないサンプルの数 | ちょうど 0 |

**MP3 経路**: 構成は同じである。ただし次の点が異なる。

- 2番目の check の name は `stream0_codec_type` である（AAC 経路の `stream0.codec_type` と表記が異なる。§13-4）
- frames_decoded の expected は復号したフレーム数そのものである
- pcm_samples の expected は §6.4 の除去後の総サンプル数であり、actual と同じ復号結果から導かれる（§13-9）

duration の突合の詳細: 両方とも値が無い場合は一致とみなす。一方だけが無い場合は不一致とする。それ以外は上表の許容差による。入力の duration は、probe が報告する値である。probe 仕様 0.3 からは、編集リストに従ってトラックが再生される時間であり（同 §5.5）、segment_duration が 0 だけの場合も同じである。それまでは、開始位置がメディアの先頭から 0.05 秒より後ろにあると、このようなファイルを拒否していた。整数・文字列の check は、両方とも値が無い場合に限り一致とみなし、それ以外は完全一致を要求する。

mismatched_samples の詳細: 実装は一時ファイルを読み直し、格納されている全てのサンプルを、同じフレーム・同じチャンネルの PCM サンプルと比較しなければならない。読み取りのコードは、書き出しのコードと共有してはならない。

- 格納されたサンプル s は、x が有限の数で、かつ |s − 32767 × clamp(x, −1.0, 1.0)| ≤ 0.501 のとき、PCM サンプル x に対応する。最も近い整数への丸めで生じる差は最大で半ステップなので、この check は §7.2 の丸めの規則を繰り返さない。残りの 0.001 は、積 x × 32767.0 を単精度で計算したときの誤差（最大 2⁻¹⁰）のための余裕である
- ファイルと PCM のどちらか一方にしか無いサンプルは、対応しないものとして数える
- ファイルを PCM WAV として解釈できない場合、この check は ok にならない

上の各 check が比べるのは、ヘッダと個数である。この check により、チャンネルの入れ替わり、1サンプルのずれ、スケールの誤り、変化したサンプル、有限でない PCM の値は、一見正しいファイルとしてではなく失敗として返る。検出できないのは、復号そのものの誤り（両辺が同じ復号結果から得られるため。独立したデコーダとの比較である §12-3 と §12-4 が受け持つ）と、値がちょうど中間にあるときに隣り合う2つの整数のどちらを選んだかである。

### 8.3 検証の失敗

- check が1つでも ok でない場合は verification_failed / mismatch になり、失敗した check の name をメッセージに列挙する。出力ファイルは作られない（§7.3）
- probe の出力が解釈できない場合、または probe が構造化エラーでない形で失敗した場合は verification_failed / mismatch になる
- mismatched_samples のために一時ファイルを読み直せない場合は verification_failed / probe_unavailable になる
- 全ての check が ok の場合に限り成功し、レポートの verified は成功時には常に `true` である（失敗はレポートではなくエラーで返るため、`verified: false` のレポートは存在しない）

## 9. レポート

### 9.1 全体構造とフィールド定義

レポートは `input` / `output` / `decode` / `streams` / `verified` / `checks` の6部からなる。フィールドの出力順序は下表の順序で固定する。値が取得できないフィールドは**省略する**（null は返さない。CSV では空欄になる）。

| フィールド | 型 | 単位 | 出現条件 | 値の決まり方 |
|---|---|---|---|---|
| input.path | 文字列 | - | 常時 | 引数で渡された入力パスそのもの |
| input.format_name | 文字列 | - | 常時 | 入口 probe の format.format_name |
| input.duration | 数値 | 秒 | 入口 probe が format.duration を返した場合 | 入口 probe の値。表記は §9.3 |
| input.size | 整数 | バイト | 常時 | 入力ファイルのバイト数 |
| input.streams | 整数 | - | 常時 | 入口 probe の streams の総数（decode 自身のコンテナ解析の数ではない。§13-8） |
| output.path | 文字列 | - | 常時 | 引数で渡された出力パスそのもの |
| output.size | 整数 | バイト | 常時 | 出力ファイルのバイト数 |
| decode.audio_tracks | 整数 | - | 常時 | MP4 経路: 音声トラックの総数。MP3 経路: 常に 1 |
| decode.selected_audio_track | 整数（1 以上） | - | 常時 | 選択された音声トラックの順番（1始まり） |
| decode.selected_stream_index | 整数（0 以上） | - | 常時 | MP4 経路: 全 trak の中での添字（0始まり。音声でないトラックも数える）。MP3 経路: 常に 0 |
| decode.codec_name | 文字列 | - | 常時 | MP4 経路: 選択トラックのコーデック名（成功時は `aac`）。MP3 経路: `mp3` |
| decode.profile | 文字列 | - | 常時 | AAC 経路: `LC`。MP3 経路: `MPEG-1 Layer III` / `MPEG-2 Layer III` / `MPEG-2.5 Layer III` のいずれか |
| decode.frames | 整数 | - | 常時 | 復号したフレーム数（AAC 経路ではアクセスユニットの数と一致する） |
| decode.samples_per_channel | 整数 | サンプル | 常時 | 出力のチャンネルあたりサンプル数（§5.3 / §6.4） |
| decode.priming_samples | 整数 | サンプル | 常時 | 先頭から除去したサンプル数（§5.3 / §6.4）。除去が無ければ 0 |
| decode.trailing_samples | 整数 | サンプル | 常時 | 末尾から除去したサンプル数（§5.3 / §6.4）。除去が無ければ 0 |
| decode.sample_rate | 整数 | Hz | 常時 | 復号結果のサンプルレート（AAC 経路では ASC 由来） |
| decode.channels | 整数 | ch | 常時 | 復号結果のチャンネル数 |
| decode.peak_abs | 数値 | - | 常時 | **量子化前**の PCM 全チャンネル・全サンプルの \|x\| の最大値。表記は §9.3 |
| decode.rms | 数値 | - | 常時 | **量子化前**の PCM 全チャンネル・全サンプルの二乗平均平方根。表記は §9.3 |
| streams[].index | 整数 | - | 常時 | 常に 0（streams は要素1つだけである） |
| streams[].codec_name | 文字列 | - | 常時 | 常に `pcm_s16le`（出力 WAV の記述である） |
| streams[].codec_type | 文字列 | - | 常時 | 常に `audio` |
| streams[].samples | 整数 | サンプル | 常時 | decode.samples_per_channel と同じ値 |
| streams[].duration | 数値 | 秒 | AAC 経路では常時。MP3 経路では sample_rate が 0 でない場合（実質常時） | samples_per_channel / sample_rate。表記は §9.3 |
| verified | 真偽値 | - | 常時 | 成功時は常に true（§8.3） |
| checks[].name | 文字列 | - | 常時 | §8.2 の check 名 |
| checks[].expected | 文字列 | - | 常時 | 期待値の文字列表現（数値も文字列として直列化される） |
| checks[].actual | 文字列 | - | 常時 | 実測値の文字列表現 |
| checks[].ok | 真偽値 | - | 常時 | §8.2 の条件による |

### 9.2 形式ごとの表現

#### JSON

- 構造は `{"input": {...}, "output": {...}, "decode": {...}, "streams": [...], "verified": true, "checks": [...]}`。インデントは空白2つ
- 文字列のエスケープ規則は probe 仕様 §8.3 の JSON と同じ
- 数値の表記は §9.3 に従う

#### XML

- 1行目に `<?xml version="1.0" encoding="UTF-8"?>` を出す
- ルート要素は `decode` とし、`verified` 属性を持つ
- 子要素は `input` / `output`（各フィールドを属性とする）、`selection`（decode 部の全フィールドを属性とする）、`streams`（子に `stream`）、`checks`（子に `check`）である。属性の順序は §9.1 の表の順序である。省略されるフィールドは属性ごと出さない
- 属性値のエスケープ規則は probe 仕様 §8.3 の XML と同じ

#### CSV

- ヘッダ行は付けない。行の末尾は LF
- 行の構成は固定である:
  - `input, path, format_name, duration, size, streams`（6列）
  - `output, path, size`（3列）
  - `decode, audio_tracks, selected_audio_track, selected_stream_index, codec_name, profile, frames, samples_per_channel, priming_samples, trailing_samples, sample_rate, channels, peak_abs, rms`（14列）
  - `stream, index, codec_name, codec_type, samples, duration`（6列。streams の要素ごとに1行だが、要素は常に1つ）
  - `check, name, expected, actual, ok`（5列。checks の要素ごとに1行）
  - `verified, true`（2列）
- 省略されるフィールドは空文字列の列になる。値の引用規則は probe 仕様 §8.3 の CSV と同じ

### 9.3 数値の表記

- duration（input.duration / streams[].duration）は小数第6位までを常に固定で出す（例: `10.000000`、`10.007800`）
- decode.peak_abs / decode.rms は小数第6位までを常に固定で出す（例: `0.189332`）
- それ以外の数値フィールドは整数で出す
- JSON / XML / CSV のいずれでも、上記の表記は同一である
- レポート全体の末尾には改行が付く。現行の参照実装では、レンダラの出力する末尾改行に加えてもう1つ改行が付き、末尾に空行が生じる（§13-5）

## 10. エラー分類

失敗は標準エラーに、次の形の JSON を1行（末尾に改行）で返す（--format の値によらず常に JSON）:

```
{"error": {"code": "<コード>", "category": "<カテゴリ>", "message": "<人間向けの説明>"}}
```

- 契約に含まれるのは **category、code、終了コード** である。message は人間向けの説明であり、その文面は契約に含まれない（実装が変えてよい）。上記の書式でコロンの後に空白が入るのは現行の参照実装の書式であり、probe 仕様 §9 の書式（空白なし）とは異なる（§13-3。JSON としての意味は同一）
- decode が返すカテゴリとコードは以下に限る。各コードの発生条件は入力と引数の言葉で定義する

| category | code | 発生条件 |
|---|---|---|
| io_error | output_is_input | §2.4 のチェック1（出力パスと入力パスが一致する） |
| io_error | output_exists | §2.4 のチェック2（出力が存在し --overwrite が無い） |
| io_error | read_failed | 入力ファイルの読み取りに失敗した（**存在しない場合を含む**。file_not_found の区別はしない。§13-1） |
| io_error | write_failed | 一時ファイルの書き込み、既存出力の除去、rename のいずれかに失敗した |
| unsupported_format | unsupported_format | §3 の判定でいずれの経路にも該当しない。moov が無い。ID3v2 ヘッダが不正（§6.1）。MPEG Layer I / II のストリーム（§6.2） |
| unsupported_format | unsupported_output | §2.4 のチェック3（出力パスが .wav で終わらない） |
| unsupported_format | no_audio_track | MP4 経路で音声トラックが1つも無い（§4.3-1） |
| unsupported_format | unsupported_codec | 選択トラックのコーデックが AAC でない、または objectTypeIndication が 0x40 でない（§4.3-3・4） |
| unsupported_format | missing_decoder_config | mp4a トラックに ASC が無い（esds が無い・読めない。§4.3-5） |
| unsupported_format | unsupported_profile | ASC の audioObjectType が 2 でない（§5.1） |
| unsupported_format | unsupported_sample_rate | ASC のサンプルレート指標が 12〜14、または明示レートが標準表に無い（§5.1） |
| unsupported_format | unsupported_channel_config | ASC の channelConfiguration が 1・2 でない（§5.1） |
| unsupported_format | unsupported_frame_length | ASC の frameLengthFlag が 1（§5.1） |
| unsupported_format | unsupported_element | ビットストリームに CCE / LFE / PCE 要素が現れた（§5.2） |
| unsupported_format | unsupported_prediction | ICS に predictor_present が立っている（§5.2） |
| unsupported_format | unsupported_gain_control | ICS に gain_control_present が立っている（§5.2） |
| unsupported_format | unsupported_extension | fill 要素に SBR 拡張（タイプ 13 / 14）が現れた（§5.2） |
| unsupported_format | unsupported_edit_list | 選択トラックの編集リストが 1.0 以外の速度で再生する部分を含む、または各部分の合計がメディアより長い（§5.3） |
| corrupt_file | truncated | ボックス範囲・終端の超過、サンプルデータがファイル範囲外、elst の切り詰め、ASC を含む AAC ビットストリームの読み越し、MP3 フレーム・サイド情報の切り詰め |
| corrupt_file | invalid_header | ボックスサイズがヘッダサイズ未満、stsc の不整合、サンプルオフセットの溢れ・不整合、stsd のエントリ欠落 |
| corrupt_file | missing_required_box | 音声トラック内の mvhd / mdhd / minf / stbl / stsd / stsz / stsc / stco または co64 の欠落（§4.1） |
| corrupt_file | invalid_bitstream | AAC のチャンネル要素の過多・チャンネル数の不一致、未知の要素 ID、ビット読み幅の異常、ms_mask_present の予約値、intensity のコードブックの位置の誤り（§5.2） |
| corrupt_file | invalid_data | MP3 経路: フレーム同期が無い・途中で失われた、途中でストリームパラメータ（バージョン・サンプルレート・チャンネル数）が変わった、フレームが1つも無い、サイド情報の値域異常 |
| invalid_argument | track_out_of_range | --track が有効範囲外（MP4 経路: 1 〜 音声トラック数。MP3 経路: 1 のみ。§4.3-2） |
| verification_failed | probe_unavailable | probe バイナリが起動できない（§2.5）、または一時ファイルを読み直せない（§8.3） |
| verification_failed | mismatch | §8.2 の check の不一致、probe の出力が解釈できない、probe が構造化エラーでない形で失敗した（§8.3） |
| verification_failed | selected_audio_stream_missing | 入口 probe の結果に選択した音声ストリームが見当たらない（§8.1） |

- 注意（規定）: 入口・出口の probe が入力または出力に対して構造化エラーを返した場合は、その category / code をそのまま引き継いで失敗する（上表のコードに限らない唯一の例外）
- 注意（規定）: **decode_required は decode 自身は返さない**。decode_required は「先に decode を通す」ことを示すために loudness / silence / extract が返すコードであり、decode が未対応の入力に対して返すのは unsupported_format である（§13-6）

## 11. ffmpeg との比較（設計 §2.1 原則6 の申告）

decode は次の軸で ffmpeg の同等操作（`ffmpeg -i input -map 0:a:N out.wav` 等）より上回らなければならない。

- **信号情報の常時報告**: 復号結果のピーク（decode.peak_abs）と RMS（decode.rms）を毎回レポートに含める。ffmpeg の通常のデコードでは得られず、astats フィルタ等の追加パスが必要である
- **決定的な失敗**: 失敗は構造化エラー（category / code / 終了コード）で返り、出力ファイルが残らない（§7.3）。ffmpeg は警告を出しながら不完全な出力を返すことがある
- **出口検証の内蔵**: 出力を probe で再計測し、さらに出力の全サンプルを復号した PCM と比較する（§8）。ffmpeg には相当する自己検証が無い
- **ギャップレス情報の報告**: 先頭と末尾から除去したサンプル数をレポートに明示する（decode.priming_samples、decode.trailing_samples）
- **提示範囲の正確さ（実測）**: 出力は、編集リストが示すサンプルと1つも違わない（§5.3）。適用できないリストは拒否する。ffmpeg 9.1 は、何も知らせずにリストと違う出力をする。10,000 サンプルと 5,000 サンプルの2つの部分に対して 15,360 サンプルを出力する。1つ目の部分がフレームの終わりまで延び、2つ目は 720 サンプル遅れて始まるためである。サンプルレートが 44,100 Hz でメディアの時間単位が 90,000 のファイルでは、1,066 サンプル（24 ミリ秒）遅れて始まる。ムービーの時間単位が 1,000 で 54,444 サンプルのファイルでは、最後の 25 サンプルを落とす。media_rate の 2.0 は無視する。decode は、示された位置から 15,000・44,100・54,444 サンプルを出力し、速度の指定は拒否する
- **短いファイルでのメモリと速度（実測）**: 5秒のステレオ MP3 では、OMVA 0.036 秒に対して ffmpeg 0.051 秒、メモリは 13 MB に対して 47 MB だった。10秒の AAC では、メモリは 13 MB に対して 48 MB だが、速度は劣る（下の「劣る軸」を参照）。ただしこれは実測値の申告であり、仕様の適合条件ではない

劣る軸は次のとおりであり、隠さずに申告する。

- **対応範囲**: コーデックは AAC-LC と MP3 のみ、チャンネルは 1〜2 のみ、サンプルレートは標準表の範囲のみである。ffmpeg は実質あらゆるコーデック・形式に対応する
- **速度（実測）**: 300秒のステレオ音声で、AAC（48kHz）は OMVA 2.2 秒に対して ffmpeg 0.50 秒、MP3（44.1kHz）は OMVA 2.1 秒に対して ffmpeg 0.55 秒であり、約4倍かかる。10秒の AAC では 0.077 秒に対して 0.057 秒だった。OMVA が速いのは、ffmpeg の起動時間の比重が大きい、ごく短いファイルだけである（2026-12-23、ffmpeg 9.1、4コアの仮想マシン。5回のうち最速、短いファイルは15回のうち最速）。0.2 までの本節は、10秒の AAC で OMVA が速いと述べていた。それは古い ffmpeg と比べた値である
- **長い入力でのメモリ（実測）**: 復号したトラック全体をメモリに持つ。上の300秒の入力で、OMVA は 178 MB（AAC）と 162 MB（MP3）を使った。ffmpeg は 48 MB で、長さによって増えない
- **iTunSMPB のギャップレス情報（実測）**: priming とパディングが iTunSMPB にしか書かれていないファイルは、両方が残ったまま復号される。fdkaac 1.0.0 は、既定の設定でそのようなファイルを作る。44.1kHz で 52,920 サンプルの音声に対して、出力は 55,296 サンプルになり、音声は 2,048 サンプル（46 ミリ秒）遅れて始まる。レポートはこのことを示さない（priming_samples は 0 になる）。ffmpeg 9.1 は、ちょうど 52,920 サンプルを出力する（§14-4）
- **PNS の波形一致**: PNS は決定的だが他デコーダとサンプル単位では一致しない（エネルギーでのみ一致する。§12）
- **入力コンテナ**: AAC は ISO BMFF のみ、MP3 は単独ファイルのみである。AAC in ADTS、MP3 in MP4 等には対応しない

## 12. 適合性テスト

適合は次の観点で判定する。数値の基準は、参照実装の開発時に実際に使われた受け入れ基準を一次情報として転記したものである（テストスイート: tests/decode/run_tests.py）。

1. **構造の正しさ**: §4〜§7 の入力判定、トラック選択、出力 WAV の形式が本仕様どおりであること
2. **サンプル数の一致**: ffmpeg 9.1 のデコード結果（pcm_s16le）と比較し、出力のサンプル数・チャンネル数・サンプルレートが**完全に一致する**こと（許容差なし）。これは、§5.3 / §6.4 の規則と ffmpeg の規則が同じ範囲を導くフィクスチャで判定する。編集リストのエントリが1つで、メディアの時間単位がサンプルレートと等しく、ムービーの時間単位で終わりを正確に示せるものである。ffmpeg 6.1.1 は、AAC トラックの末尾のパディングを残すため、比較の基準にならない
3. **波形の一致（決定的フィクスチャ）**: ffmpeg のデコード結果と比較し、サンプルごとの絶対誤差の最大値が **64 LSB 以下**、かつ波形差分の RMS 誤差が **2 LSB 以下**であること。48kHz ステレオおよび 32kHz モノラルのフィクスチャでは、最大絶対誤差の基準は **128 LSB 以下**とする（RMS 誤差の基準は同じ）。フィクスチャには、§5.2 のジョイントステレオの規則を使うステレオのファイルを含めなければならない。M と S の両方、M だけ、同相と逆相の intensity を、長い窓と短い窓で確かめる。ノイズの共有は、ffmpeg 9.1 が行わないため除く
4. **エネルギーの一致（PNS を含むフィクスチャ）**: サンプル単位の比較は行わない。ffmpeg の結果と比較し、1024 サンプルのフレームごとの RMS の差が **15% 以下**、スペクトルを16等分した各部分のファイル全体での平均レベルの差が **0.75 dB 以下**であること。ビットストリームでのノイズのエネルギーの1段階は 1.5 dB（振幅で 19%）なので、どちらの基準も、起こりうる最小の誤りより小さい。これより大きく下げることはできない。乱数の値が違うだけの ffmpeg 9.1 と FAAD2 2.11.1 でも、1フレームで最大 6% の差が出る。フィクスチャは、かなりの割合のバンドにノイズを含み、無音に近いフレームを含まないものでなければならない。0.2 までの基準は1フレームあたり 5% だったが、フィクスチャがエンコーダの帯域より上の音だったため、ほぼ全てのフレームが 1 LSB に満たず、PNS については何も確かめていなかった
5. **エラーの一致**: 次の各ケースで、本仕様の表どおりの category / code が返り、出力ファイルが残らないこと:
   - MPEG Layer II のストリーム → unsupported_format
   - 途中で切断された MP3 → corrupt_file / truncated
   - MP3 経路で --track 2 → invalid_argument / track_out_of_range
   - WAV 入力 → unsupported_format / unsupported_format
   - 壊れた MP4 → corrupt_file / truncated
   - 映像のみの MP4 → unsupported_format / no_audio_track
   - --track の範囲外指定 → invalid_argument / track_out_of_range
   - 出力パスが .wav でない → unsupported_format / unsupported_output
   - 出力パスと入力パスが同一 → io_error / output_is_input
   - 既存の出力に対する --overwrite なしの実行 → io_error / output_exists
6. **検証の自己完結**: 成功した実行では §8.2 の全 check が ok であり、レポートの verified が true であること
7. **バイト同一性の位置づけ**: 出力 WAV のバイト列が他の実装と完全一致することは適合条件にしない。内部演算の精度と丸めの完全な固定は未決である（§14-1）。判定は 2〜4 の数値基準による
8. **出口での仕込み欠陥**: §8.2 で読み直すファイルに次の欠陥のどれかを仕込んだ場合、対応しなくなった全てのサンプルを mismatched_samples が数えること: チャンネルの入れ替わり、1フレームのずれ、1サンプルの1ステップの変化、1フレームの欠落または追加、スケールが 32767 でなく 32768、NaN または無限大の PCM の値
9. **提示範囲**: 表を次のように変えたファイルの出力が、同じフレームを編集リストなしで復号した結果のうち、§5.3 が示すサンプルとちょうど一致すること。フレームの途中の終わり、メディアの途中の開始と終わり、メディアの終わりとの差がムービーの時間単位で1単位に満たない終わり、メディアの終わりをわずかに超える終わり、segment_duration が 0、編集リストなしでフレームより短い最後のサンプル、最後のデルタが 0 のものとフレームより長いもの、2つの部分（逆順を含む）、部分の前の空の編集、バージョン 1 のリスト、サンプルレートと異なるメディアの時間単位。media_rate が 1.0 でない場合と、各部分の合計がメディアより長い場合は、unsupported_format / unsupported_edit_list になること
10. **サンプルエントリ**: MP4 の AAC と、バージョン 1 と 2 のエントリを持つ MOV の AAC を、48000 Hz、88200 Hz、96000 Hz で復号できること。MOV ファイルに対する出力が、同じフレームと同じ編集リストを持つ MP4 ファイルに対する出力と、バイト単位で一致すること

## 13. 実装との差異（現行の参照実装と家族の流儀の食い違い）

参照実装は probe 仕様の制定より前に開発されたため、家族の流儀と食い違う点がある。以下は現状の記録であり、どちらを正とするかは各項目の注記による。

1. **read_failed と file_not_found の不統一**: decode は入力読み取りの失敗を全て io_error / read_failed とし、ファイルが存在しない場合も区別しない。probe 仕様 §9 は file_not_found を別コードとして定義している。家族全体での統一はエラー分類の正本の整備（Fable レビュー指摘 #1）の中で決める。本仕様は現行の実態（read_failed）を転記した
2. **moov 欠落時のコードの非対称**: moov が無い場合は unsupported_format / unsupported_format だが、mvhd が無い場合は corrupt_file / missing_required_box になる（§4.1）。probe では moov 欠落も missing_required_box である。decode のコンテナ解析が probe と別実装であることに起因する
3. **エラー JSON の空白**: decode の最上位エラー JSON はコロンの後に空白が入る書式で出力される（§10）。probe 仕様 §9 の書式は空白なしである。JSON としての意味は同一だが、文字列として比較する利用者は注意が要る
4. **check 名の表記の揺れ**: AAC 経路の `stream0.codec_type`（ドット）と MP3 経路の `stream0_codec_type`（アンダースコア）で表記が異なる（§8.2）。レポートを利用する側は両方に対応する必要がある。将来の統一は検討事項である
5. **レポート末尾の空行**: レポートの出力には末尾にもう1つ改行が付き、空行で終わる（§9.3）。probe 仕様の流儀は末尾の改行1つである
6. **decode_required を返さない**: decode は未対応の入力に対して unsupported_format を返す。WAV 入力に対しても同様であり、loudness / silence が「decode が必要な入力」に返す decode_required とは役割が異なる（§10 の注意）
7. **invalid_data は decode 固有のコード**: MP3 経路の corrupt_file / invalid_data は probe 仕様の分類には無いコードである。ビットストリーム内部の不整合を表すために decode が導入した
8. **input.streams の出所**: レポートの input.streams は入口 probe の報告するストリーム総数であり、decode 自身のコンテナ解析が数えた trak 数ではない（§9.1）。2つの解析器が併存しているため、両者が食い違う入力ではレポートの値と decode の内部状態が一致しないことがあり得る
9. **MP3 経路の pcm_samples check は独立でない**: expected と actual の両方が同じ復号結果から導かれるため、サンプル数の導出そのものの誤りを検出できない（§8.2）。AAC 経路の frames_decoded は入力コンテナのサンプル表と突合するため独立である
10. **--track の数値でない値は usage エラー**: `--track abc` は終了コード 2 の usage エラーになる（§2.2）。loudness / silence では、数値パラメータの不正は invalid_argument / invalid_range で返される流儀であり、家族内で揃っていない

## 14. 未決事項

1. **演算精度とバイト同一性**: 内部演算の精度（f32 / f64 の使い分け）、演算順序、量子化の完全な固定を行えば、実装間でバイト同一の出力を要求できる。しかし参照実装は精度を固定しておらず（IMDCT は一部 f64、その他は f32、逆量子化はテーブル化された powf 近似）、本仕様はバイト同一性を適合条件にしていない（§12-7）。バイト同一性を将来の版で要求するかどうかは未決である（Fable レビュー指摘 #5 への対応として明記する）
2. **巨大な入力での WAV ヘッダの扱い**: 出力のサンプル数が u32 のデータ長で表せる範囲を超える場合（44.1kHz ステレオで約6.8時間超）、現行の参照実装はヘッダのデータ長を u32 の最大値で頭打ちにしながら、サンプル自体は全て書き出すため、ヘッダと実データが食い違う。この範囲の入力での実測確認が取れておらず、正しい扱い（エラーにするか、RF64 を使うか）は未決である
3. **サンプル数 0 の音声トラック**: フレームが0個の音声トラックに対しては、0サンプルの WAV が正常に出力される想定だが、出口検証の duration check の振る舞いを含め、実測による確認が取れていない
4. **iTunSMPB**: priming とパディングがここにしか書かれていない AAC ファイルのために対応するかどうかは未決である。行う場合は §5.3 の改訂が要る
5. **対応範囲の拡張**: HE-AAC（SBR / PS）、多チャンネル（5.1 等）、AAC in ADTS の対応可否と時期は未決である。いずれも本仕様の版を上げて定義する
6. **仕様のライセンスとガバナンス、適合スイートの置き場所**: probe 仕様 §13 と共通の未決事項であり、そちらで決める
7. **エラー分類の正本との関係**: §10 のコード表は現行の参照実装の実態の転記であり、家族共通のエラー分類の正本（Fable レビュー指摘 #1）が整備された時点で、そちらに合わせて改訂される可能性がある
8. **空の編集が示す遅延**: 音声の前にある空の編集は、ファイル内のほかのトラックに対して音声を遅らせる。decode は、この遅延を無音として書き出すことも、報告することもしない（§5.3）。出力を映像と組み合わせ直す場合、利用者は遅延を入力ファイルから得る必要がある。報告するかどうかは未決である

---

## 変更履歴

| 版 | 日付 | 内容 |
|---|---|---|
| 0.3-draft 訂正 | 2026-12-23 | **probe 0.3（§3、§8.2）。** decode は、入力を今も probe 仕様のバージョン 0.2 に従って読むが、出力は、現行の probe が報告する値と比べる。編集の長さが 0 だけで、メディアの先頭から 0.05 秒より後ろで始まる AAC のトラックは、verification_failed で拒否していた。probe が、このようなトラックの再生される時間を報告するようになったため、復号できるようになった。チャンネル数と MP3 ファイルの長さも、probe 0.3 の値になる |
| 0.3-draft 訂正 | 2026-12-23 | **サンプルエントリ（§4.2、§12-10）。** `esds` を QuickTime が置く場所から探していなかったため、MOV ファイルの AAC を全て missing_decoder_config で拒否していた。65535 Hz を超える AAC は、probe が違うサンプルレートを報告していたため、verification_failed で拒否していた。どちらも probe 仕様 §5.4 の規則で読むようにした。ffmpeg 9.1、FDK AAC、FAAC の AAC 275 ファイルを MOV に入れ直したところ、全て復号でき、209 は MP4 の場合とバイト単位で同じ、残りは MOV の編集リストが除くサンプルだけが無い出力になった |
| 0.3-draft | 2026-12-23 | **ジョイントステレオの誤りを直した（§5.2）。** 規則が仕様書に無く、参照実装は3つの点で ISO/IEC 14496-3 と違っていた。いずれの場合も `verified: true` を返していた。指定ありのバンドで M と S の片方のコードブックが 0 のとき、MS の復元を省いていた。そのため、両チャンネルが同じ信号は、左チャンネルにしか出なかった。intensity のバンドの右チャンネルは約 2^25 分の1の大きさ、つまり無音になり、ms_mask_present が 2 のときは符号も反転していた。指定ありのバンドで、両チャンネルのノイズを共有していなかった。テストスイートのフィクスチャは ffmpeg 6.1.1 で作ったもので、このようなバンドを含んでいなかった。出口の check は、ファイルを復号した PCM と比べるもので、入力とは比べない。修正後の結果は、4種類のエンコーダ（ffmpeg 9.1 と 6.1.1、FDK AAC 2.0.2、FAAC 1.30）で作った 281 ファイルで確かめた。223 ファイルは ffmpeg 9.1 と 1.3 LSB 以内で一致する。修正前は、このうち 139 ファイルが一致しなかった。残りの 58 ファイルはノイズを含む。どの帯域のレベルも、ffmpeg 9.1 と FAAD2 2.11.1 のうち近い方との差が 1.3 dB 以下である。**提示範囲。** 出力を、ファイルが提示する部分とちょうど一致させた（§5.3）。AAC トラックの末尾のパディングを編集リストと `stts` に従って除去し、編集リストの全てのエントリを適用する。decode が適用できないリストは拒否する（unsupported_edit_list、§10）。0.2 までは、最初に提示されるサンプルから最後のフレームの終わりまでを全て出力していた。編集リストの終わりがそれより 0.05 秒を超えて早いファイルは、verification_failed / mismatch で失敗していた。末尾から除去したサンプル数を、MP3（§6.4）を含めて、新しいフィールド decode.trailing_samples に報告する（§9.1）。CSV では priming_samples の次の列に加わる。§9.2 は以前から14列と書いていたが、実際は13列だった。これで14列になる。**比較。** ffmpeg との比較（§11）と適合条件（§12-2〜§12-4、§12-9）の相手を、6.1.1 から最新の安定バージョンの 9.1 に変えた。9.1 に対しては、ごく短いファイルを除いて decode のほうが遅い |
| 0.2-draft | 2026-12-23 | 出口の check に mismatched_samples を追加した（§8.2）。書き出したファイルの全サンプルを、復号した PCM と比較する。あわせて、失敗時の扱い（§8.3、§10）と適合条件（§12-8）を定めた。0.1 までの出口の check は、ヘッダと個数だけを見ていた。出力ファイルと、ほかの全ての項目は変わらない。ffmpeg に劣る軸に、長い入力での速度を加えた（§11） |
| 0.1-draft | 2026-12-07 | 初版。Fable レビュー（2026-12-07）指摘 #2 への対応として、参照実装 decode（AAC-LC / MP3）の現行挙動をもとに作成 |
