# OMVA analyze 契約仕様

| 項目 | 内容 |
|---|---|
| 文書名 | OMVA analyze 契約仕様 |
| 版 | 0.4-draft（2026-12-24） |
| 状態 | **ドラフト・未公開**。全体設計 v0.3 §4 の段に属さない横断部品「素材の地図」の最初の実装仕様 |
| 参照実装 | kajisho5/OMVA の analyze v1（Rust、外部クレートゼロ）。本仕様の記述は起草時点の設計決定と、参照する各部品仕様（probe 0.4 / decode 0.5 / silence 0.2 / loudness 0.5）の実挙動に基づく |
| 一次規格・参照仕様への参照 | ISO/IEC 14496-12（ISO BMFF。stss / stts / chpl の構造）、probe 契約仕様（基本情報の定義）、silence 部品仕様（無音区間の定義）、loudness 部品仕様（ラウドネス測定の定義）、decode 契約仕様（ファイルが AAC-LC / MP3 のどのサンプルを再生するかと、その量子化） |

## 1. この仕様の位置づけ

- analyze は、1回の呼び出しで素材の「地図」を構造化レポートで返す部品である。地図とは、素材の中身を機械が読める形で要約したものであり、利用者（主に AI エージェント）が「素材が何であり、どこに何があるか」を、素材を再生・デコードし直すことなく把握するために使う
- analyze の契約とは probe と同様、**何を受け付け（入力）、何を返すか（出力）、どう失敗するか（エラー）** の3点の約束を指す。実装方法は契約に含めない。ただし各節の値の導出方法は「同じ入力に同じ地図を返す」ことを保証するために必要な範囲で本仕様が規定する
- analyze は**再定義をしない**。基本情報は probe 仕様の定義を、無音区間は silence 仕様の定義を、ラウドネス値は loudness 仕様の定義を、そのまま参照する。analyze が新しく定義するのは「節の束ね方」「節の利用可否の表現」「音声測定のパイプライン（§7）」「キーフレーム時刻とチャプターの導出（§5・§6）」だけである
- analyze は**出力メディアを作らない**。成果物はレポートのみであり、入力ファイルも書き換えない（全体設計 §2.2-8「壊さない」）。レポートをファイルに書く場合（§2.1 の --output）は、そのファイルだけが書き込み対象になる
- 規範表現: 本仕様で「**なければならない**」「**してはならない**」と書いた規定は適合の必須条件である。「**出力される**」「**省略される**」は適合実装の観測可能な挙動を定義する。「現行の参照実装では〜」と書いた箇所は情報提供であり、規定ではない

## 2. インターフェース

### 2.1 起動形式

```
analyze [--format <形式>] [--output <レポートパス>] [--overwrite] <ファイル>
```

- `<形式>` は `json` / `xml` / `csv` のいずれか（大文字小文字を区別する）。省略時は `json`
- `--format` は複数回指定できる。その場合は**最後の指定**が有効になる
- `--output` を指定した場合、レポートは標準出力ではなくそのファイルに書かれ、標準出力には何も書かない。`--output` の値として入力ファイルと同一のパスを指定した場合は io_error / output_is_input になる。出力先が既に存在し `--overwrite` が無い場合は io_error / output_exists になる（既存部品の流儀）。これらの検査は処理の実行前に行い、失敗した場合はレポートを作らない
- --output への書き込みに際し、analyze はまず、生成したレポートを、出力先と同じフォルダの新しいファイル（一時ファイル）に書き込む。名前は、出力パスにプロセス番号と `.part` を付けたものとし、同じ名前があれば番号を足す。このために既存のファイルを上書きしたり、消したりすることはない（ムービーモデル仕様 §5.6）。書き込み完了後、一時ファイルを読み戻し、生成したレポートとバイト単位で一致することを検証する。この検証に成功した場合に限り、一時ファイルを出力先パスへリネームする。リネームが成功するまで出力先パス自体には一切手を加えないため、--overwrite の有無によらず、いかなる失敗が生じても出力先に既存のファイルがあればその内容は元のまま保たれる。一時ファイルの書き込み失敗、またはそのリネームの失敗は io_error / write_failed として報告する。読み戻し自体が I/O エラーで失敗した場合は verification_failed / probe_unavailable（検証手段が実行できなかった場合）として報告する。読み戻しで内容の不一致が検出された場合は verification_failed / mismatch として報告する。いずれの失敗の場合も、一時ファイルは削除する。
- `--overwrite` は `--output` が無い場合は無効であり、エラーにもしない
- 位置引数（ファイルパス）はちょうど1個でなければならない。オプションと位置引数の順序は自由である

### 2.2 引数の構文ミス（usage エラー）

次のいずれかに該当する場合、実装は usage エラーとし、標準エラーに `Usage: analyze [--format json|xml|csv] [--output <path>] [--overwrite] <file>` の1行だけを書いて終了コード **2** で終了しなければならない。構造化エラー（§14）は返さず、標準出力には何も書かない。

1. 位置引数が無い、または2個以上ある
2. `--format` / `--output` の値が後続引数として与えられていない（引数列の末尾にある）
3. `--format` の値が `json` / `xml` / `csv` のいずれでもない（空文字列を含む）
4. `--format` / `--format=` / `--output` / `--output=` / `--overwrite` のいずれでもない、`-` で始まる引数がある（したがって `-` で始まるファイル名は指定できない）

### 2.3 終了コードと出力先

| 状況 | 終了コード | 標準出力 | 標準エラー |
|---|---|---|---|
| 成功（--output なし） | 0 | §13 のレポート | 何も書かない |
| 成功（--output あり） | 0 | 何も書かない（レポートはファイルへ） | 何も書かない |
| 処理の失敗 | 1 | 何も書かない | §14 の構造化エラー（JSON 1行） |
| 引数の構文ミス | 2 | 何も書かない | usage の1行 |

### 2.4 決定性と環境非依存

- 同一のファイル内容に対しては、常にバイト単位で同一のレポートを返さなければならない。レポートにはファイルパス・時刻・乱数を含めない（ただし §13 の `input.path` は呼び出し側が渡したパス文字列そのものであり、既存部品の流儀として含める。パスの表記が違えばレポートも変わるが、ファイル内容が同じでパスも同じなら同一である）
- **実装間でのバイト完全一致の適用範囲**: 本セクションが定めるバイト完全一致要件は、コンテナ構造から導出されるレポート部分（`info`、`keyframes`、`chapters`）には全面的に適用され、これらは probe の演算・丸め規則（probe セクション 2.4 を参照）に従う。測定部分（`silence`、`loudness`）については、レポートはセクション 7 で生成される測定サンプル（セクション 7.2 で規定されるサンプルの量子化を含む）の決定的な関数である。したがって、量子化後の測定サンプルが一致する任意の2つの実装間では、バイト完全一致が成立する。AAC/MP3 の一次標準はデコーダについて許容誤差ベースの適合性のみを規定しているため、analyze はそれ自体では、独立したデコード実装間でビット完全一致するデコード済みサンプルを保証しない。その保証は音声デコード契約の責務である。リファレンスのデコード実装を用いた場合、測定部分の値は、単体の無音検出およびラウドネス測定コンポーネント（セクション 16）とビット単位で一致する。
- 外部プロセスを起動しない。デコード・測定は全て自前実装で行う

## 3. 入力と形式判定

- 受け付ける入力は、probe 仕様の3形式、つまり **ISO BMFF（MP4 / MOV / M4A 等）、MPEG オーディオ（MP3、MP2、MP1）、WAV** である。以下の「MP3」は、MPEG オーディオのほかの2つのレイヤも含む。それらの音声は測定できない（§7.2）
- 形式の判定手順は probe 仕様 §3 と同一とする。ほかの形式の入力は unsupported_format / unsupported_format の全体エラーになる
- 判定に成功した入力については、まず基本情報（§4）を導出する。基本情報の導出が全体エラーになる入力（moov が無い、ボックス構造の破損等）は、そのエラーが analyze 全体のエラーになる

## 4. 基本情報節（info）

- レポートの `info` 節は、probe 仕様 §5（ISO BMFF）/ §6（MPEG オーディオ）/ §7（WAV）で定義される `streams` と `format` を、そのままの構造・値・表記で含む。再定義はしない。参照実装では、probe と同じコードの結果である
- フィールドの省略規則、数値の表記と丸め（probe 仕様 §8.4）も probe 仕様に従う
- `info` 節は成功時には常に出力される。節の `status` は持たない（基本情報が取れない場合は §3 のとおり全体エラーになるため）

## 5. キーフレーム地図節（keyframes）

### 5.1 対象

- 対象は ISO BMFF 入力の、probe の codec_type が `video` である各トラックである。MP3 / WAV 入力、および映像トラックを持たない ISO BMFF 入力では、`tracks` は空の配列になる（エラーにはしない）
- `tracks` の要素は、対象トラックの出現順（streams の index の昇順）に並ぶ

### 5.2 導出の定義

記号: 対象トラックについて、`stts` のエントリ列を (count_k, delta_k)（k = 0, 1, 2, ...）とし、サンプル番号は **1 始まり**とする。サンプル i の開始時刻（メディアタイムライン上）は次のとおり定義する。

- サンプル i の開始位置（タイムスケール単位）P(i) = 「サンプル 1 から i−1 までのデルタの合計」。すなわち、エントリ列を展開したときの、サンプル i の直前までの delta の累積である。P(1) = 0
- サンプル i の開始時刻 T(i) = P(i) / mdhd_timescale（秒）。mdhd_timescale は対象トラックの mdhd の timescale である。timescale が 0 の場合は時刻を導出できず、そのトラックは §5.3 の unavailable になる
- キーフレームのサンプル番号集合 S は次のとおり定める:
  - `stss` ボックスがある場合: stss のエントリ列（1 始まりのサンプル番号）が S である。エントリ数が 0 の場合は S は空集合である
  - `stss` ボックスが無い場合: ISO BMFF の定義により全サンプルが同期サンプルであるため、S は全サンプル（1 から総サンプル数まで）である
- 報告する時刻列は、S の要素のうち **1 ≤ i ≤ 総サンプル数** を満たすものについて T(i) を求め、サンプル番号の昇順に並べたものである。範囲外の stss エントリは無視する（エラーにしない。probe 仕様 §5.2 の「失敗しても継続する」流儀に倣う）
- 総サンプル数は stts の count の合計である。stts が無い、または宣言されたエントリがボックス範囲内に収まらない場合は、そのトラックは §5.3 の unavailable になる
- **elst（編集リスト）は適用しない**。報告する時刻はメディアタイムライン上の位置であり、提示時刻への変換は v0.1 の範囲外とする（未決事項 §17-2）
- 時刻の表記は小数第6位まで（probe 仕様 §8.4 の duration の表記と同一）

### 5.3 トラック要素の形

- 導出できたトラック: `{ "stream_index": <streams の index>, "count": <時刻列の長さ>, "times": [<秒>, ...] }`
- 導出できなかったトラック（§5.2 の timescale 0 / stts 異常）: `{ "stream_index": <index>, "status": "unavailable", "code": <§14 のコード>, "message": <人間向けの説明> }`。`code` は下表に従って割り当てる。この場合も節全体は `status: "ok"` のままとし、他のトラックの地図は返す（黙ってトラックを欠かさない）
- 節自体は常に `status: "ok"` を持ち、`tracks` を含む

以下のコード（Registry §4.4 で定義）は、トラックを導出できなかった原因となる条件に応じて割り当てる:

| 条件 | code |
|---|---|
| mdhd の timescale が 0 | invalid_header |
| stts box が存在しない | missing_required_box |
| mdhd box が truncated、または宣言された stts のエントリが box の範囲に収まらない | truncated |

## 6. チャプター節（chapters）

### 6.1 所在と読み方

- チャプターは ISO BMFF の `chpl` ボックスから読む。探索順序は: (1) `moov` の直下の `chpl`、(2) `moov` の直下の `udta` の直下の `chpl`。最初に見つかったものだけを使う
- MP3 / WAV 入力、および chpl が無い ISO BMFF 入力では、チャプターは空の一覧になる（エラーにはしない）
- chpl ボックスの内容の読み方（オフセットはボックス内容の先頭から）:
  - バイト 0 がバージョンである。**バージョンが 1 でない chpl は無視し、チャプターが無いものとして扱う**
  - オフセット 4〜7 は予約領域であり、読まない
  - オフセット 8 の u8 がチャプター数 N である
  - オフセット 9 から、各チャプターは「開始時刻（u64、ビッグエンディアン。単位は **100 ナノ秒**）＋タイトル長（u8）＋タイトル（タイトル長バイト、UTF-8）」の繰り返しである
  - 宣言された N 件分がボックス範囲内に収まらない場合は、chpl は壊れているものとして §6.3 の unavailable になる
  - タイトルが UTF-8 として不正な場合は、置換文字（U+FFFD）で置き換える（probe 仕様の fourcc 文字列化の流儀）

### 6.2 フィールドの導出

- チャプターは chpl 内の出現順に並べ、`index` は 0 始まりの連番とする（開始時刻で並べ替えない）
- `start` = 開始時刻（100ns 単位）/ 10,000,000（秒）
- `end` = 次のチャプターの `start`。最後のチャプターについては、info.format.duration が定義されていればその値、定義されていなければ省略する（null は返さない）
- `title` = タイトル文字列。タイトル長が 0 の場合は空文字列である
- 時刻の表記は小数第6位まで

### 6.3 節の形

- 正常な場合: `{ "status": "ok", "chapters": [ { "index": 0, "start": 0.000000, "end": 5.000000, "title": "..." }, ... ] }`
- chpl が壊れている場合: `{ "status": "unavailable", "code": "truncated", "message": "..." }` とし、`chapters` は含めない

## 7. 音声測定のパイプライン

無音節（§8）とラウドネス節（§9）は、共通の「測定対象サンプル列」に対して計算する。本節はそのサンプル列の導出を定義する。目的は、analyze の測定値が独立部品 silence / loudness の出力と一致することであり、そのために analyze は独立部品の連鎖（decode → WAV → silence / loudness）と**同じサンプル**を測定する。

### 7.1 測定対象トラックの選択

- 測定対象は、info.streams のうち codec_type が `audio` である**最初の**ストリーム（index が最小のもの）とする。これは、decode が `--track` の指定なしで選ぶトラックである。複数音声トラックから任意のものを選ぶ手段は、このバージョンでは提供しない（未決事項 §17-3）
- 音声ストリームが1つも無い入力では、無音節とラウドネス節はともに §11 の unavailable（code: `no_audio_track`）になる
- WAV / MP3 入力の streams は常に音声1つであり、それが測定対象になる

### 7.2 形式ごとのサンプル導出

- **WAV**: loudness / silence が WAV から読むのと同じ規則でサンプルを読む。受け付ける PCM 形式は pcm_s16le / pcm_s24le / pcm_s32le / pcm_u8（loudness 仕様 §3.1）とし、正規化は符号付き n ビット整数は v = 生値 / 2^(n-1)、pcm_u8 は v = (生値 − 128) / 128 とする。float WAV、その他の形式は測定不能（§11）とする
- **MP3 と ISO BMFF**: サンプルは、decode が同じファイルに対して書き出すものと同じで**なければならない**（decode 仕様 §4〜§6）。中身は、ファイルが再生する音声である。priming とパディングは含まず、トラックの部分と部分の間、および部分の中にある休止は無音とする。サンプルがムービーフラグメントに書かれている場合も、別の MP3 ファイルが後ろにつながれていて1つ目の終わりより後ろにある場合も同じである。参照実装では、両部品が同じコードを実行する（`omva::sound`）。decode が拒否するものは測定不能とする（§11.2）。aac 以外の ISO BMFF の音声コーデックすべてと、レイヤ I・II の MPEG オーディオを含む
- **音声と矛盾する時刻**: decode 仕様 §8.2 の check のうち `drift` または `stream0.duration` が不合格になるファイルは、測定不能とする（§11.2、code: `mismatch`）。decode はこのようなファイルに対して出力を書かないため、値が一致すべき相手がない
- **デコード結果の量子化（重要）**: MP3 / AAC のデコード結果（f32 のサンプル値 x）は、測定に先立ち、decode 部品が WAV に書き出すときと同一の量子化（decode 仕様 §7.2）を経なければならない。すなわち、各サンプルについて「x を [−1.0, 1.0] にクランプし、32767.0 を掛け、四捨五入（f32 の round、0.5 は絶対値が増える向き）して i16 化し、v = i16値 / 32768.0 とする」。これにより、analyze の測定サンプルは「decode の出力 WAV を silence / loudness に渡したときのサンプル」とビット単位で同一になる
- 測定サンプルのチャンネル数・サンプルレートは、WAV では fmt の宣言値、デコードではデコーダの出力（AAC は AudioSpecificConfig の値、MP3 はフレームヘッダの値）とする

### 7.3 測定の適用範囲

- チャンネル数が、silence / loudness の範囲である 1 または 2 の場合に限り測定を行う。WAV のチャンネル数が 0 または 3 以上の場合は、測定不能（§11、code: `unsupported_format`）とする。decode は、このようなストリームを独自のコードで拒否する（§11.2）
- デコードが途中で失敗した場合（ビットストリームの破損等）は、測定不能とし、その失敗の category / code を節側に保持する（§11）。部分的にデコードできたサンプルだけで測定してはならない

## 8. 無音節（silence）

- 無音区間の定義は **silence 部品仕様 §2 を正とする**（無音フレームの判定、区間の定義、最小サンプル数 M = ceil(D × sample_rate) を含む）。本仕様では再定義しない
- パラメータは silence の既定値に固定する: 閾値 T = −60 dBFS、最小継続時間 D = 2.0 秒。パラメータを変える手段は v0.1 では提供しない（未決事項 §17-4）。使ったパラメータは節内に併記し、結果だけから実行条件を再現できるようにする（silence 仕様 §8-5 の自己記述性）
- 節の内容は silence 部品のレポートのうち input を除く部分（parameters / segments / summary）と、測定対象の stream_index、および §7 で得たサンプル数・サンプルレート・チャンネル数を含む。フィールドの定義と表記（peak_dbfs は小数第2位、秒は小数第6位、threshold_amplitude は小数第6位）は silence 仕様 §6 に従う
- 測定できなかった場合は §11 の unavailable になる

## 9. ラウドネス節（loudness）

- 測定項目と定義は **loudness 部品仕様 §2 を正とする**（Integrated Loudness / True Peak / Sample Peak / LRA / Momentary・Short-term の最大値）。測定のみを行い、正規化はしない。本仕様では再定義しない
- 節の内容は loudness 部品の測定モードの measurement と同一のフィールド集合とし、表記（Integrated / True Peak / Sample Peak / Momentary / Short-term は小数第2位、LRA は小数第1位）も loudness の流儀に従う。測定不能な入力（全サンプルが 0、等）では loudness と同様に各値は null となり、理由が `note` に併記される。これは unavailable ではなく、測定が成立した結果としての null である（§11.2）
- 測定できなかった場合は §11 の unavailable になる

## 10. シーン節（scenes）

- シーン検出（場面転換点の検出）は映像の画素デコードを前提とし、映像デコード基盤に依存する**将来節**である
- v0.1 では、シーン節は入力の内容によらず常に次の形で出力されなければならない:

```json
"scenes": { "status": "unavailable", "code": "decode_required", "message": "scene detection requires the video decode foundation, which is not part of analyze v1" }
```

- **黙って節を欠かしてはならない**。映像トラックの有無にかかわらず（音声のみの入力でも）節は常に出力する。将来、映像デコード基盤が入りシーン検出が実装された版では、この節の形が拡張される（§17-5）

## 11. 節の利用可否モデル

### 11.1 status の意味

- レポートの各節（info を除く）は `status` フィールドを持ち、値は `ok` または `unavailable` のいずれかである
- `unavailable` の節は、必ず `code`（§14 の分類体系のコード）と `message`（人間向けの説明）を伴う。その節の測定値フィールドは含めない
- 1つの節が unavailable であっても、他の節は可能な限り導出して返す。**節の失敗を全体の失敗にしてはならない**。全体エラーになるのは §3（形式判定・基本情報の導出の失敗）と §12（検証の不一致）だけである

### 11.2 unavailable になる条件（音声系の節）

無音節とラウドネス節は、次の場合に unavailable になる。両節は同じサンプル列に依存するため、原則として同時に unavailable になる:

| 条件 | code |
|---|---|
| 音声ストリームが無い | no_audio_track |
| 音声コーデックが aac でない（ISO BMFF） | unsupported_codec |
| WAV が対応 PCM 形式の範囲外（float を含む） | unsupported_format |
| WAV のチャンネル数が 0 または 3 以上 | unsupported_format |
| ファイルが示す時刻が音声と矛盾する（§7.2） | mismatch |
| decode がトラックまたはストリームを拒否するか、デコードが失敗した | その失敗の code（decode 仕様 §10）。例: unsupported_channel_config、no_samples、invalid_bitstream |

- ただし §9 のとおり、全サンプルが 0 の入力で Integrated が測れないことは unavailable ではない（測定は成立し、値が null になる）

## 12. 検証設計（共通フロー: 入口 probe → 実行 → 内部再測定で突合）

analyze は出力メディアを作らないため、検証の対象は「地図そのもの」である。各節の導出を独立した第2の方法で再導出し、突合してから報告する（silence 仕様 §5.2 の流儀）。

- 次を `checks`（name / expected / actual / ok）として突合する。形式は既存部品と同一とする:
  - `audio_sample_count`（音声測定を行った場合のみ）: expected = ファイルが示すチャンネルあたりのサンプル数、actual = 測定に実際に渡したチャンネルあたりのサンプル数。ok は完全一致。ファイルが示す値の定義は形式ごとに次のとおり: WAV は data チャンクのフレーム数（data サイズ / block_align）。AAC と MP3 は、decode 仕様がテーブルまたはフレームヘッダから求めるチャンネルあたりのサンプル数（同仕様 §5.3・§6.4）であり、decode 部品の check である pcm_samples の期待値と同じである
  - `silence_segments_rescan`（無音節が ok の場合のみ）: expected = 第1走査の区間列、actual = ブロック単位の集計による第2走査の区間列。ok は区間列（開始・終了サンプルの列）の完全一致
  - `keyframes_rescan`（映像トラックが1つ以上ある場合のみ）: expected = 第1の導出によるキーフレーム時刻列、actual = stss / stts を独立に再読して再導出した時刻列。ok は全トラック分の完全一致
- 全 check が ok のときのみ `verified: true` として成功を返す。1つでも不一致なら、レポートを返さず `verification_failed / mismatch` で失敗を返す（silence 仕様 §5.2 の読み替え: 検証に失敗したレポートは返さない）
- 上記の check が1つも作られない入力（音声が無く映像も無い ISO BMFF 等）では、checks は空の配列となり、verified は true とする

## 13. 出力（レポート形式）

### 13.1 全体構造

レポートは次の節からなる。出力順序はこの順序で固定する。

1. `input`: `{ "path": <呼び出し側が渡したパス文字列> }`
2. `info`: `{ "streams": [...], "format": {...} }`（§4）
3. `keyframes`: §5 の節
4. `chapters`: §6 の節
5. `silence`: §8 の節
6. `loudness`: §9 の節
7. `scenes`: §10 の節
8. `verified` と `checks`: §12

### 13.2 JSON

- インデントは空白2つ。末尾に改行（LF）を付ける。文字列のエスケープは probe 仕様 §8.3 の JSON の規則と同一とする
- 数値の表記: 秒（duration 系）は小数第6位まで固定。ラウドネス系は §9 の桁数。整数はそのまま。値が取得できないフィールドは**省略する**（null は返さない）。ただし次を例外とする: (1) loudness の測定値フィールド（§9）は loudness の流儀により null を返すことがある。(2) silence 節（§8 が参照）のセグメントの `peak_dbfs` は、セグメント内が全て 0 の場合に null となる（silence 仕様 §2.5 による）。これら以外のフィールドが null になることはない
- 骨格:

```json
{
  "input": { "path": "..." },
  "info": {
    "streams": [ { "index": 0, "codec_name": "h264", "codec_type": "video" } ],
    "format": { "format_name": "mov,mp4,m4a,3gp,3g2,mj2", "size": 123456 }
  },
  "keyframes": { "status": "ok", "tracks": [ { "stream_index": 0, "count": 4, "times": [0.000000, 3.000000, 6.000000, 9.000000] } ] },
  "chapters": { "status": "ok", "chapters": [ { "index": 0, "start": 0.000000, "end": 5.000000, "title": "Opening" } ] },
  "silence": { "status": "ok", "stream_index": 1, "sample_rate": 48000, "channels": 2, "samples": 480000,
    "parameters": { "threshold_db": -60.0, "threshold_amplitude": 0.001000, "min_duration": 2.0, "min_samples": 96000 },
    "segments": [ { "start_sample": 48000, "end_sample": 168000, "start": 1.000000, "end": 3.500000, "duration": 2.500000, "peak_dbfs": null } ],
    "summary": { "segment_count": 1, "total_silent_samples": 120000, "total_silent_duration": 2.500000, "silent_ratio": 0.500000 } },
  "loudness": { "status": "ok", "stream_index": 1,
    "measurement": { "integrated_lufs": -23.04, "true_peak_dbtp": -1.20, "sample_peak_dbfs": -1.31, "lra_lu": 6.2, "momentary_max_lufs": -10.11, "shortterm_max_lufs": -12.34 } },
  "scenes": { "status": "unavailable", "code": "decode_required", "message": "scene detection requires the video decode foundation, which is not part of analyze v1" },
  "verified": true,
  "checks": [ { "name": "audio_sample_count", "expected": "480000", "actual": "480000", "ok": true } ]
}
```

### 13.3 XML

- 1行目に `<?xml version="1.0" encoding="UTF-8"?>` を出す。末尾に改行（LF）を付ける
- ルート要素は `analyze` とする。節は要素で表し、スカラー値は属性、繰り返し要素（stream / track / chapter / segment / check）は子要素で表す（silence / loudness の流儀）。unavailable の節は `<scenes status="unavailable" code="..." message="..."/>` のように属性のみで表す
- 属性値のエスケープは probe 仕様 §8.3 の XML の規則と同一とする

### 13.4 CSV

- ヘッダ行は付けない（probe 仕様 §11.5 の決定に従う）。行の末尾は LF
- 行の種類と列順は固定である:
  - `input, path`
  - info の stream 行と format 行: probe 仕様 §8.3 の CSV の列順と同一（行の先頭が `stream` / `format`）
  - `keyframe, stream_index, ordinal, time`（キーフレーム1件につき1行。ordinal は 0 始まり）
  - `chapter, index, start, end, title`（end が省略される場合は空欄）
  - `silence_parameters, stream_index, sample_rate, channels, samples, threshold_db, threshold_amplitude, min_duration, min_samples`（無音節が ok の場合のみ）
  - `segment, start_sample, end_sample, start, end, duration, peak_dbfs`（区間ごとに1行。peak_dbfs が null の場合は空欄）
  - `silence_summary, segment_count, total_silent_samples, total_silent_duration, silent_ratio`（無音節が ok の場合のみ）
  - `loudness, stream_index, integrated_lufs, true_peak_dbtp, sample_peak_dbfs, lra_lu, momentary_max_lufs, shortterm_max_lufs`（ラウドネス節が ok の場合のみ。null の値は空欄）
  - `unavailable, section, code, message`（unavailable の節ごとに1行。section は `chapters` / `silence` / `loudness` / `scenes` のいずれか。キーフレームのトラック単位の unavailable は `unavailable, keyframes[<stream_index>], code, message` とする）
  - `check, name, expected, actual, ok`
  - `verified, true|false`
- 値の引用規則は probe 仕様 §8.3 の CSV の規則と同一とする

## 14. エラー分類

失敗は標準エラーに、既存部品と同一の形の JSON を1行（末尾に改行）で返す（--format の値によらず常に JSON）:

```
{"error":{"code":"<コード>","category":"<カテゴリ>","message":"<人間向けの説明>"}}
```

- 契約に含まれるのは **category、code、終了コード** である。message の文面は契約に含まれない。基本情報のエラーには、probe 仕様 §9 のとおり `details` が付く。
- 本節は OMVA Error Taxonomy Registry 0.7 §6 に従い、(1) 本仕様が参照するコードとその analyze における発生条件、(2) 本仕様が新規に定義するコードの宣言、の2部構成とする。

### 14.1 参照するコード

analyze が全体エラーとして返すのは以下に限る。各コードは OMVA Error Taxonomy Registry 0.7 の記載節で定義され、発生条件欄には analyze に固有の発生条件を記す。

| category | code | Registry § | 発生条件 |
|---|---|---|---|
| io_error | file_not_found | §4.1 | 指定されたパスが存在せず、読み取りが「存在しない」で失敗する |
| io_error | io_error | §4.1 | それ以外の読み取り失敗（パスが通常ファイルを指していない、権限が無い等） |
| io_error | output_exists | §4.1 | --output の出力先が既にあり --overwrite が無い |
| io_error | output_is_input | §4.1 | --output の出力先が入力と同一 |
| io_error | write_failed | §4.1 | §2.1 の書き込み手順に従ったレポートの --output への書き込み失敗（一時ファイルの書き込みまたはリネームの失敗） |
| unsupported_format | unsupported_format | §4.3 | §3 の判定手順で3形式のどれにも該当しない。または、読まない MP4/MOV ファイルである（probe 仕様 §9） |
| unsupported_format | external_media_data | §4.3 | トラックのサンプルが別のファイルにある（probe 仕様 §9） |
| corrupt_file | （基本情報導出自身のコード；§4.4） | §4.4 | 基本情報の導出（§4）が全体エラーになる場合、そのエラー（truncated / invalid_header / missing_required_box / no_audio_frames のいずれか）をそのまま返す |
| verification_failed | mismatch | §4.6 | §12 の突合の不一致 |
| verification_failed | probe_unavailable | §4.6 | §12 の突合が行う再導出――本部品における検証手段――が実行できなかった場合（§2.1 の書き戻し検証が読み戻しの I/O 失敗により実行できない場合を含む） |

### 14.2 新規に定義するコード

本仕様は新規にコードを定義しない。本節でかつて定義していた `decode_required` は OMVA Error Taxonomy Registry 0.7 §5（決定 D1） により廃止され、再利用してはならない。その意味は `decode_required`（Registry §4.3）に引き継がれている。

- 節の中でだけ現れるコード（すなわち unavailable の節やトラック要素の `code` として現れるコード）は全体エラーにはならず、報告書の他のどこにも現れない。完全な一覧は以下の通り:
  - keyframes のトラック要素（§5.3）: invalid_header / missing_required_box / truncated（§5.3 の割り当て表による）
  - chapters（§6.3）: truncated
  - scenes（§10）: decode_required
  - silence / loudness（§11.2）: no_audio_track / unsupported_codec / unsupported_format / mismatch、および decode が入力を拒否するかデコードが失敗した場合はその失敗の code（§11.2 により保持される）。後者は、decode 仕様 §10 にある unsupported_format と corrupt_file のカテゴリのコードのうち、unsupported_output を除いたものである
- これ以外のコードが節やトラック要素の `code` として現れることはない。これらのコードはいずれも OMVA Error Taxonomy Registry 0.7 で定義されている（unsupported_format 系列は §4.3、corrupt_file 系列は §4.4、mismatch は §4.6）。これらは節の中に現れることによって全体エラーになることはない。ただし §14.1 にあるコードは、全体エラーとしても現れうる。

## 15. ffmpeg より良い点

原則6（全体設計 §2.1-6）の申告。ffmpeg / ffprobe で同じ情報を得ようとすると、複数コマンドの組み合わせとテキスト解析が必要になる:

1. **1回の呼び出しで地図が揃う**: 基本情報（ffprobe）、キーフレーム時刻（ffprobe の packet 走査）、チャプター（ffprobe）、無音区間（ffmpeg silencedetect の stderr テキスト）、ラウドネス（ffmpeg loudnorm / ebur128 の stderr テキスト）を、別々のコマンドとログ解析なしに、1つの構造化レポートで返す
2. **節の欠落を黙らない**: 得られない情報は節ごと・トラックごとに `unavailable` と理由コードで明示する。ffmpeg 系は「出力に現れない」ことが「無い」ことと「失敗した」ことの区別をつけない
3. **境界がサンプル単位で正確**: 無音区間の境界は silence の定義によりサンプル添字が正であり、analyze でも同じ値が返る（silencedetect の秒表示のずれは silence 仕様 §8 に実測がある）
4. **検証内蔵**: 地図の各節は独立した再導出と突合してから返され、`verified` と `checks` が同梱される。ffmpeg 系に相当する仕組みはない
5. **測定値の突合可能性**: 音声測定は独立部品（silence / loudness）と同一のサンプル・同一の定義で計算されるため、analyze の値と独立部品の値を機械的に突合できる

## 16. 適合性テスト（検証可能性）

| 規定 | 検証の観点 | 方法 |
|---|---|---|
| §2.2 usage エラー | 各条件で終了コード 2、usage 1行のみ、構造化エラーが無いこと | 再現 |
| §2.4 決定性 | 同一入力を2回実行し、レポートがバイト単位で一致すること | フィクスチャ突合 |
| §4 基本情報 | info 節が probe の出力（streams / format）と一致すること | フィクスチャ突合 |
| §5 キーフレーム | 既知の GOP 構造で作ったフィクスチャで、時刻列が stss / stts から手計算した値と一致すること。stss 無しでは全サンプル時刻になること | 定義ベース |
| §6 チャプター | chpl を持つフィクスチャで start / end / title が一致すること。バージョン 1 以外は無視されること | 定義ベース |
| §7 パイプライン | MP4 / MP3 入力で、analyze の無音区間が「decode の出力 WAV に対する silence の出力」とサンプル単位で一致し、ラウドネス値が「同じ WAV に対する loudness の出力」と一致すること（丸め後の表記まで同一）。入力には、MP4 ファイルをフラグメント化したもの（元のファイルと同じ無音区間を返さ**なければならない**）、音声の途中に空白のあるファイル、続けてつないだ2つの MP3 ファイルを含める | フィクスチャ突合 |
| §8・§9 定義参照 | WAV 入力で、analyze の無音区間・ラウドネス値が独立部品の出力と一致すること | フィクスチャ突合 |
| §10 シーン節 | どの入力でも scenes が unavailable（decode_required）で常に出力されること | 再現 |
| §11 利用可否 | 音声の無い MP4 で silence / loudness が no_audio_track の unavailable になり、他の節が返ること。aac 以外の音声では unsupported_codec に、6チャンネルの WAV では unsupported_format に、サンプルレートの3倍遅い時刻が書かれた音声では mismatch になること | 再現 |
| §12 検証 | checks の各項目が ok で verified が true になること | フィクスチャ突合 |
| §14 エラー | 存在しないパス → file_not_found、非メディア → unsupported_format、--output の既存ファイル → output_exists 等 | 再現 |

## 17. 未決事項

1. 仕様文書のライセンスとガバナンス（probe 仕様 §13 と共通の未決）
2. キーフレーム時刻への elst（提示時刻）適用の要否（§5.2）。および stss が無い場合の全サンプル列挙が巨大になる入力での上限・要約形式の要否
3. 複数音声トラックの選択手段（--track）の要否（§7.1）
4. 無音節のパラメータ（--threshold / --min-duration）を analyze でも変えられるようにするか（§8）
5. シーン節の将来の形: 検出アルゴリズム（ヒストグラム差分等）と閾値、節のフィールド定義は映像デコード基盤の仕様と合わせて決める（§10）
6. ラウドネス節の 5.1ch 対応（loudness 仕様 §9-2 と同じ制約を引き継ぐ）
7. チャプターのもう1つの表現形式（テキストトラックによる QuickTime チャプター）を chpl と併せて読むか。v0.1 は chpl のみを対象とする
8. キーフレーム地図にフレーム種別（I/P/B）やサイズ等の画素・パケット情報を併記するか
9. **フラグメント化されたファイル。** info セクションと音声のセクションは、ムービーフラグメントを読む。キーフレームとチャプターのセクションは、まだ独自の読み取り処理を持ち、フラグメントを読まない。このようなファイルでは、キーフレーム地図の count が 0 になる。次に、これらをムービーモデルに移す（movie-model-spec.md §12-1）
10. **メモリ。** 測定するサンプルと、それにフィルタをかけたコピーを、1値あたり8バイトでメモリに保持する（loudness 仕様 §8）。44.1 kHz ステレオの10分で 0.82 GB を使った（実測）。1時間ではその6倍になる。decode 自体は、音声が長くなってもメモリの使用量が増えない

## 変更履歴

- 0.4-draft（2026-12-24）: probe 仕様 0.4 と decode 仕様 0.5 に合わせた。音声のどこが収録かを `iTunSMPB` だけで示すファイルでは、長さにも、測定するサンプルにも、エンコーダのサンプルを含めない。これまで、このようなファイルでは、無音の時刻がどれも約 48 ミリ秒遅れていた
- 0.3-draft 訂正（2026-12-24）: 一時ファイルに固有の名前を付ける（§2.1）。これまでは常に出力パスに `.part` を付けた名前で、ユーザーが同じ名前のファイルを持っていると、それを消していた
- 0.3-draft（2026-12-23）: 音声のセクションが、decode 仕様 0.4 のサンプルを測定するようになった（§7.2）。参照実装は、独自のデコーダを持たなくなった。バージョン 0.3 の decode が誤っていた場合に、値が変わる。フラグメント化されたファイルは、空と報告していた。続けてつないだ2つの MP3 ファイルのうち2つ目が ID3 タグで始まる場合は、2つ目を省くか、何も測定していなかった。休止を省いていた。ファイルがどの部分も再生しないトラックを、測定していた。ファイルに書かれた時刻が音声より少し短い収録は、編集リストがある場合、終わりの部分を測定していなかった。一部の MP3 と AAC のストリームは、誤って復号するか、拒否していた（decode 仕様の変更履歴）。時刻の check が不合格の場合のコードは mismatch である（§11.2、§14.2）。`audio_sample_count` は、デコーダから得た数ではなく、ファイルが示す数と比べる（§12）。未決事項 9 はキーフレームとチャプターだけを挙げるようにし、10 を加えた
- 0.2-draft（2026-12-23）: info セクションと形式の判定を、probe 仕様 0.3 に合わせた（§3、§4）。そこで新しく加わったフィールドは、ここでも新しく加わる。`width`、`height`、`codec_name`、`channels` と長さは、バージョン 0.1 が誤っていた場合に変わることがある。probe が拒否するファイルは、同じコードと同じ `details` で拒否する（§14）。`external_media_data` が加わった。ほかのセクションがまだ読めないものを、未決事項 9 に書いた
- 0.1-draft 訂正（2026-12-23）: AAC の測定を、decode 仕様の 0.3-draft に合わせた。ジョイントステレオを ISO/IEC 14496-3 の定義どおりに復号する（decode 仕様 §5.2）。これまでは、多くのステレオファイルで右チャンネルを無音または小さすぎる音として測定していたため、ラウドネスが低く報告されていた。ファイルが示す終わりより後ろのサンプルは測定しない（decode 仕様 §5.3）。適用できない編集リストを持つ入力は、測定不能とする。§7.2 と `audio_sample_count` の定義（§12）は、decode 仕様を参照する。
- 0.1-draft 訂正（2026-12-09）: keyframes のトラック単位 unavailable について、§5.3 にコード割り当て表（invalid_header / missing_required_box / truncated）を追加。§14.2 の最後の箇条書きを、節の中で現れうるコードの完全な一覧（§5.3、§6.3、§10、§11.2）に置き換えた。§13.2 の「省略する、null は返さない」の例外（loudness の測定値フィールドと silence 節のセグメント peak_dbfs）を列挙した。参照実装はすでに §5.3 の割り当てに準拠しており、変更していない。
- 0.1-draft 訂正（2026-12-08）: セクション 2.4 のバイト完全一致要件の適用範囲を明確化し、コンテナ由来のセクション（probe の演算規則に従い、全面的に対象となる）と測定セクション（実装間で量子化後のデコードサンプルが一致する範囲でのみバイト完全一致となり、AAC/MP3 の一次標準はデコーダのビット完全一致を保証しない）とを区別した。
- 0.1-draft 訂正（2026-12-08）: §14 を OMVA Error Taxonomy Registry の2部構成（発生条件付きの参照コードと、新規定義コードの宣言を分離する形式）へ移行。`decode_required` を `decode_required`（Registry D1）に置き換え、§10・§11・§13・§14・§16 全体に反映。廃止されるコードのメッセージ文面（「シーン検出には動画デコード基盤が必要であり、analyze v1 には含まれない」旨）は変更しない。§14 に `write_failed` を追加し、--output への書き込み失敗を全体エラーとして扱う（Registry D3）。`probe_unavailable` の発生条件を Registry の定義（D4）に合わせ、§12 の再導出を本部品における検証手段として明示。§2.1 の --output 書き込み手順を frame / loudness 両部品と揃え、同一ディレクトリ内の `.part` 一時ファイルへの書き込み、バイト単位の読み戻し検証、その後のリネームという手順とし、いかなる失敗時にも一時ファイルを削除し、書き込み開始前に前回実行の古い一時ファイルを削除する旨を明記した。本訂正後、analyze が新規に定義するコードは無い。参照実装は同日付で追随済み。
- 0.1-draft（2026-12-07）: 初版。新部品 analyze（素材の地図）の実装仕様として起草。基本情報・無音・ラウドネスの定義は既存仕様を参照し、節の利用可否モデル（§11）と音声測定パイプライン（§7）を新規に定義した
