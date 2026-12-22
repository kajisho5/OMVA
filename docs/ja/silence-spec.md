# OMVA silence 部品仕様（第3段・2番目の部品）v0.2 ドラフト

2026-12-05 作成、2026-12-23 改訂（v0.2）。全体設計 v0.3（video-editing-engine-overall-design.md）§4 の第3段「測る・整える」の2番目の部品 silence の実装仕様。前提資料: loudness 仕様（omva-stage3-loudness-spec.md）、probe 契約仕様 0.3（WAV ファイルの読み方）、既存部品（probe / remux / cut / extract / join / decode / loudness）の CLI・レポート・エラー分類の実物、ffmpeg 8.1.2 の silencedetect の実測（本書 §8）。

状態: ドラフト。参照実装 silence v0.1 は実装済みであり、受け入れテストは tests/silence/run_tests.py にある。v0.2 は、probe 仕様の規則によるファイルの読み取りであり（§3、§7）、参照実装はこれに追随している。

## 1. 役割と責任

- 音声の中の**無音区間を検出して報告する**。1部品＝1責任の原則（全体設計 §2.1-2）に照らし、silence の責任は「閾値以下の区間の検出と、その境界の実測報告」に限る。区間を切り取る・除去する・音量を測るのは silence の責任ではない（切り取りは cut、音量は loudness の責任）
- silence は**出力ファイルを作らない**。成果物はレポートのみであり、入力ファイルも書き換えない（全体設計 §2.2-8「壊さない」）
- 検出の定義は本書 §2 が正であり、ffmpeg silencedetect の出力との一致は定義ではない（全体設計 §8「意味論の独立」）。ただし移行期の比較可能性のため、パラメータの既定値と無音の判定式は silencedetect と意図的に揃えてある（§2.3）

## 2. 検出の定義

### 2.1 サンプル値

- 入力 WAV の PCM サンプルを、チャンネルごとの振幅値 v として読む。正規化は loudness と同一とする（符号付き n ビット整数は v = 生値 / 2^(n-1)、pcm_u8 は v = (生値 − 128) / 128）。v の範囲は -1.0 以上 1.0 以下
- 「フレーム」とは、同一時刻の全チャンネル分のサンプルの組を指す。フレームの添字は 0 始まりで、チャンネルあたりのサンプル数と一致する

### 2.2 無音フレーム

- 閾値（dBFS）を T、振幅閾値を A = 10^(T/20) とする
- フレームが**無音**であるとは、そのフレームの**全チャンネル**について |v| <= A が成り立つことである（1チャンネルでも超えれば無音ではない）。比較は以下（<=）であり、A にちょうど等しい振幅は無音に数える
- チャンネル別に判定するモード（ffmpeg の mono オプション相当）は v0.1 の範囲外とする（未決事項 §9-2）

### 2.3 パラメータ

| パラメータ | 既定値 | 定義 |
|---|---|---|
| 閾値 T（--threshold） | -60 dBFS | dBFS の数値。末尾の「dB」（大文字小文字を区別しない）を許容する。0 以下でなければならない。A = 10^(T/20) であり、既定値 -60 は A = 0.001 で、ffmpeg silencedetect の noise 既定値 0.001 と等しい |
| 最小継続時間 D（--min-duration） | 2.0 秒 | 0 以上の秒数。サンプル数への換算は §2.4 |

### 2.4 区間（セグメント）

- **無音ラン**とは、無音フレームが連続する極大な並びをいう。開始サンプル s（最初の無音フレームの添字）、終了サンプル e（最後の無音フレームの添字 + 1、排他的終了）、長さ L = e − s（サンプル数）で表す
- 最小サンプル数 M は、M = ceil(D × sample_rate) とする（D と sample_rate の積を f64 で計算し、その天井を取る、という計算方法自体を定義とする）
- 無音ランは、L >= M のとき、かつそのときに限り**区間として報告する**。L < M のランは報告しない（黙って捨てるのではなく、報告されなかったことは summary の件数が区間のみを数えることで読み取れる。短いランの集計自体は未決事項 §9-5）
- ファイル先頭から始まるラン（s = 0）と、ファイル末尾で終わるラン（e = 総フレーム数）も、同じ規則で扱う。末尾のランはファイル終端で閉じたものとして報告する
- 区間の秒表現は start = s / sample_rate、end = e / sample_rate、duration = L / sample_rate とし、小数第6位までで出力する（probe 仕様の数値表記の流儀）。秒は表示用であり、境界の正はサンプル添字のほうである

### 2.5 測定値の併記

- 入力全体のサンプルピーク（全チャンネル・全フレームの |v| の最大値）を dBFS で併記する。ピーク振幅 P に対し peak_dbfs = 20 × log10(P)。P = 0（全サンプルが 0）の場合は数値化せず null とする
- 各区間についても、その区間内のピークを同じ定義で併記する（区間内が全て 0 なら null）

## 3. 入力インターフェース

- 入力の形式は probe 仕様 §3 で判定し、WAV ファイルは同 §7 に従って読む。loudness と同じである
- 入力は **PCM の WAV ファイル**に限る。silence は圧縮音声を直接受けない
  - 想定する主経路: 基盤デコード（decode: AAC-LC / MP3 → WAV 出力）の出力 WAV、および loudness と同じ入力範囲。受け付ける PCM 形式は loudness §3 と同一とする（pcm_s16le / pcm_s24le / pcm_s32le / pcm_u8。float WAV は受け付けない）
  - チャンネル: モノラル／ステレオを v0.1 の範囲とする。3チャンネル以上は `unsupported_format` で弾く（loudness v0.1 と同じ制限。未決事項 §9-3）
  - サンプルレート: 任意
- MP4/MOV または MP3 を直接渡された場合は、黙って処理せず `unsupported_format / decode_required` で弾き、「先に decode を通す」ことをメッセージに含める（loudness・extract の前例に倣う）。それ以外の形式は decode も読まないため、すべて `unsupported_format / unsupported_format` とする。probe 仕様 §3 の表にある形式であれば、`details.format` が名前を示す

## 4. CLI

```
silence [--format json|xml|csv] <input.wav> [--threshold <dB>] [--min-duration <秒>]
```

- 測定のみを行い、ファイルは一切作らない・書き換えない
- 終了コードと入出力の流儀は既存部品に統一する: 成功 0 ／ 構造化エラー 1（stderr に JSON）／ 引数の構文ミスは usage 表示で 2
- パラメータの値が不正な場合（数値でない、閾値が正、最小継続時間が負、等）は `invalid_argument / invalid_range` とする

## 5. 検証設計（共通フロー: 入口 probe → 実行 → 内部再測定で突合）

silence は出力ファイルを作らないため、出口 probe の対象は「検出結果そのもの」である。検出を2つの独立した走査で行い、突合してから報告する。

### 5.1 入口（実行前）

- probe 仕様 §7 の規則で入力を実測し、WAV/PCM であること、sample_rate・channels・総フレーム数（ヘッダ申告値）を取得する

### 5.2 内部再測定と突合

- 第1走査: フレームを先頭から順に走査し、§2 の定義どおりに区間を検出する
- 第2走査（再測定）: ブロック単位の集計による独立した走査で区間を再導出し、第1走査の区間列（s / e の列）と完全一致することを確認する。実装方法の違いによる共通原因故障を避けるため、第2走査は第1走査と走査単位・集計方法を変える
- 次を `checks`（name / expected / actual / ok）として突合する。形式は既存部品と同一とする
  - `sample_count`: expected = ヘッダ申告のフレーム数、actual = 実際に読み取ったフレーム数。ok は完全一致
  - `segments_rescan`: expected = 第1走査の区間数、actual = 第2走査の区間数と境界列。ok は区間列の完全一致
  - `segments_consistency`: 区間が昇順・非重複で、全て 0 <= s < e <= 総フレーム数 の範囲内にあり、区間長の合計が summary の total_silent_samples と一致すること
- 全 check が ok のときのみ `verified: true` として成功を返す。1つでも不一致なら、レポートを返さず `verification_failed / mismatch` で失敗を返す（全体設計 §2.2-8 の「検証に失敗した出力は残さない」を、出力がレポートである本部品では「検証に失敗したレポートは返さない」と読み替える）

## 6. レポート形式

- 形式は既存部品に統一する: `--format json|xml|csv`、成功時は stdout にレポート
- JSON の骨格:

```json
{
  "input": { "path": "...", "format_name": "wav", "codec": "pcm_s16le", "sample_rate": 48000, "channels": 2, "samples": 240000, "duration": 5.000000, "sample_peak_dbfs": -12.04 },
  "parameters": { "threshold_db": -60.0, "threshold_amplitude": 0.001000, "min_duration": 2.0, "min_samples": 96000 },
  "segments": [
    { "start_sample": 48000, "end_sample": 168000, "start": 1.000000, "end": 3.500000, "duration": 2.500000, "peak_dbfs": null }
  ],
  "summary": { "segment_count": 1, "total_silent_samples": 120000, "total_silent_duration": 2.500000, "silent_ratio": 0.500000 },
  "verified": true,
  "checks": [
    { "name": "sample_count", "expected": "240000", "actual": "240000", "ok": true }
  ]
}
```

- フィールドの定義:
  - `input.samples` はチャンネルあたりのフレーム数。`input.duration` は samples / sample_rate（小数第6位まで）。`input.sample_peak_dbfs` は §2.5 の定義で、小数第2位まで。全サンプルが 0 の場合は null
  - `parameters.threshold_db` は解釈後の数値（「dB」接尾辞は含めない）。`parameters.threshold_amplitude` は A = 10^(T/20) を小数第6位まで。`parameters.min_samples` は §2.4 の M
  - `segments` は開始サンプルの昇順。区間が無ければ空の配列とする（エラーにはしない）。`peak_dbfs` は §2.5 の定義で小数第2位まで、区間内が全て 0 なら null
  - `summary.total_silent_samples` は報告された区間の長さの合計。`summary.silent_ratio` は total_silent_samples / input.samples（小数第6位まで）。総フレーム数が 0 の入力では silent_ratio は 0 とする
- XML はルート要素を部品名（`silence`）とし、input / parameters / segments / summary / checks を要素と属性で表す（loudness の流儀）
- CSV は probe と同じくヘッダなしの固定列順で、次の行を基本とする: `input` 行、`parameters` 行、区間ごとの `segment` 行、`summary` 行、`check` 行、`verified` 行

## 7. エラー分類

カテゴリおよびコードは OMVA Error Taxonomy Registry 0.5 により定義される。本節では、silence が参照するコードと、silence におけるその発生条件のみを示す。

| category | code | Registry § | silence における発生条件 |
|---|---|---|---|
| io_error | file_not_found | §4.1 | 入力ファイルが存在しない |
| io_error | io_error | §4.1 | その他の読み取り失敗（パスが通常ファイルを指していない、権限が無い等） |
| unsupported_format | unsupported_format | §4.3 | WAV、MP4/MOV、MP3 のどれでもない（probe 仕様 §3 の表にある形式なら、`details.format` が名前を示す）、対応 PCM 形式の範囲外、3チャンネル以上、float WAV |
| unsupported_format | decode_required | §4.3 | MP4/MOV ファイルまたは MP3 が直接渡された。先に decode を通す |
| corrupt_file | invalid_header | §4.4 | WAV ヘッダの値が不正、または fmt チャンクか data チャンクが2つある |
| corrupt_file | missing_required_box | §4.4 | fmt チャンクまたは data チャンクが無い |
| corrupt_file | truncated | §4.4 | fmt チャンクまたは data チャンクがファイルの終端を超えている（`details` が `chunk`、`stated_bytes`、`present_bytes` を示す）、または fmt チャンクが 16 バイト未満 |
| corrupt_file | no_audio_frames | §4.4 | ファイルが ID3 タグで始まるが、その後ろに読めるものが無い |
| invalid_argument | invalid_range | §4.5 | パラメータが不正（--threshold が数値でない・正の値、--min-duration が数値でない・負の値、等） |
| verification_failed | mismatch | §4.6 | 内部再測定の突合不一致（§5.2） |

本仕様で新規に定義するコードはない。上記のコードはすべて OMVA Error Taxonomy Registry 0.5 から参照している。

## 8. ffmpeg（silencedetect）より良い点

原則6（全体設計 §2.1-6）の申告。比較対象の挙動は ffmpeg 8.1.2 の silencedetect を 2026-12-05 にこの環境で実測したものである:

実測した silencedetect の挙動:
- パラメータは noise（振幅比、既定 0.001 = -60 dBFS）、duration（既定 2 秒）、mono（既定 false = 全チャンネル判定）
- 出力は stderr へのテキスト行のみ（`silence_start: 1` / `silence_end: 3.500021 | silence_duration: 2.500021`）。機械可読な構造化データは返らない
- 終了位置は「閾値を超えた最初のフレーム」の時刻で表される。実測では、デジタル無音 [1.0, 3.5) の直後にゼロ交差から始まる正弦波が続く入力で、silence_end が 3.500021（真の終端から +1 サンプル）と報告された。信号の立ち上がり方に依存して終端がずれ、その背後のサンプル位置はログからは復元できない
- duration 未満の無音はログに一切現れない。「無音が無い」ことと「無音はあるが短い」ことがログからは区別できない
- 使ったパラメータ、入力の実測値（サンプル数・ピーク）、区間の合計などは一切報告されない

この部品が上回る軸は次のとおり:

1. **構造化レポートが第一級**: 区間・パラメータ・入力実測・検証結果が常に構造化されて stdout に返る。silencedetect は stderr のテキストログしかなく、利用側はログの文字列解析を強いられる
2. **サンプル精度の境界**: 区間境界を整数のサンプル添字（start_sample / end_sample）で併記し、秒はそこから導く。silencedetect は10進秒のみで、終端は信号の立ち上がり方で ±数サンプルずれることが実測でも確認でき、その内訳が分からない
3. **測定値の併記**: 入力の実測（サンプル数・ピーク）、区間ごとのピーク、無音の合計と比率が同じレポートに入る。silencedetect では別途 astats や probe を回さないと得られない
4. **検証内蔵**: 検出を独立した第2走査で再導出し、境界列の一致・範囲・合計を突合してから成功を返す。silencedetect に検証の仕組みはない
5. **自己記述性**: レポートに使ったパラメータ（閾値 dB と振幅換算、最小継続時間とサンプル換算）が残るため、結果だけから実行条件を再現できる。silencedetect のログ行にはパラメータが残らない
6. **失敗の構造化**: 圧縮音声を渡せば decode_required が返るなど、失敗は分類つきで返る

## 9. 未決事項

1. 閾値の振幅比指定（ffmpeg の noise=0.001 形式）を --threshold の別記法として併用するか
2. チャンネル別（mono）検出モードの要否（§2.2）
3. 3チャンネル以上の対応範囲（§3）
4. float WAV の可否（loudness §9-3 と同じく、扱いは loudness と揃える）
5. 最小継続時間未満の短い無音ランの集計（件数・合計サンプル数）を summary に出すか（§2.4）
6. 近接区間のマージ（短い非無音ギャップを挟んだ無音同士の結合、判定のヒステリシス）の要否
7. 区間ごとのチャンネル別ピークの併記が必要か

## 変更履歴

- v0.2 ドラフト（2026-12-23）: 入力の形式の判定と WAV ファイルの読み取りを、probe 仕様 0.3 の規則に合わせた（§3）。変わる点は、loudness 仕様 v0.5 の変更履歴に挙げたものと同じである。検出の定義と、これまで受け付けていたファイルの値は、すべて変わらない。未実装と書いたままだった状態の行を直した
- v0.1 ドラフト訂正（2026-12-08）: §7（エラー分類）の参照をOMVA Error Taxonomy Registry 0.1（§4.x）に統一し、同レジストリの2部構成（発生条件付き参照コード一覧＋新規コードを定義しない旨の宣言）に合わせて節を再構成。コード・カテゴリ・意味の変更はなし
- v0.1 ドラフト（2026-12-05）: 初版。第3段の2番目の部品として起草
