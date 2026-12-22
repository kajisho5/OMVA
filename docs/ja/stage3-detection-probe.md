# OMVA 第3段 欠陥を仕込んだ素材による検出率の測定: 方法と記録

| 項目 | 内容 |
|---|---|
| 文書名 | OMVA 第3段 seeded-defect probing（欠陥を仕込んだ素材による検出率の測定） |
| バージョン | 0.2（2026-12-23） |
| 状態 | **方法を確定し、結果を記録した**（最初は 2026-12-18、loudness の訂正後に 2026-12-23 に再度）。ロードマップの第3段の完了条件「seeded-defect probing（欠陥を仕込んだ素材）で仕込んだ異常の検出率を測定し、記録すること」に対応する |
| プローブ | `tests/detection/run_probe.py`（Python 標準ライブラリのみ。black の部分は libx264 付きの ffmpeg を使う） |
| 測定した部品 | silence v0.1（`src/silence.rs`）、black v0.1（`src/black.rs`）、loudness v0.1（`src/loudness.rs`） |
| 一次規格への参照 | ITU-R BS.1770-5（K 特性フィルタの係数、ゲーティング、997 Hz の基準値、トゥルーピークの読み取り不足の式）。無音と黒の定義は各仕様のものである |
| 参照する文書 | ロードマップ（第3段）、silence 仕様 v0.1、black 契約仕様 0.2-draft、loudness 仕様 v0.3 |

## 1. この文書の位置づけ

- 各部品の受け入れテスト（`tests/silence`、`tests/black`、`tests/loudness`）が確かめるのは「レポートが期待値と一致するか」である。このプローブが確かめるのは別の問いである: **「素材に欠陥を仕込んだとき、部品はどれだけの割合でそれを報告するか」**。答えは欠陥のクラスごとの割合である
- ここでの seeded defect は、ロードマップと同じく**素材に仕込んだ欠陥**を指す。このリポジトリにはもう一つの用法（テストスイートを試すために実装へ仕込む欠陥）があるが、それではない。§7 では、その2つ目の手法をプローブ自身に対して一度だけ使う
- プローブは部品を変更しない。部品に見つかった欠陥は §9 に記録し、ここでは修正しない
- プローブは CI では実行しない。black の部分に libx264 付きの ffmpeg が必要で、1回の実行に数分かかる

## 2. 用語

- **仕込み**: 生成した素材の、位置が分かっている場所（フレームの連続、ピクチャの連続、またはプログラム全体）に置いた1つの異常
- **定義内の仕込み**: 使用中のパラメータのもとで、部品の仕様が「報告しなければならない」と定めている仕込み
- **定義外の仕込み**: 人が見れば同じ種類の欠陥だが、既定のパラメータでの定義が除外しているもの（例: 最小長より1フレーム短い無音、しきい値より輝度が1段階高いピクチャ、片方のチャンネルだけの音切れ）。既定値で検出されない範囲を測るためのものであり、部品の誤りではない
- **調整したパラメータ**: 定義外の仕込みを定義内に入れるパラメータの値（存在する場合）。プローブは同じファイルをこの値でもう一度実行する
- **報告された**: silence と black では、部品が、定義によって仕込みの範囲に入る区間だけを、先頭と末尾の次の番号まで正確に報告したこと。1フレームずれた報告は「報告された」に数えない。loudness では、測定値が §6.1 で宣言した規則によって許容範囲外と判定されたこと
- **想定外の報告**: 定義に含まれない区間が報告されたこと（仕込みの無いファイルを含む全ファイルが対象）。loudness では、適合するプログラムが異常と判定されたこと
- **検出率**: 報告された仕込みの数を仕込んだ数で割った値。**クラスごと**に出す。全体を1つにまとめた数値は出さない。その値は、プローブが各クラスの仕込みを何個生成したかで決まってしまうためである

## 3. 共通の方法

1. 素材はシード付きの乱数生成器から生成する。使うのは `random.Random(seed).random()` だけである（Python がバージョン間で再現性を保証しているメソッド）。既定のシードは 20261218
2. **正解は、素材の構成と仕様の定義から決める**。部品の出力から決めることはない。プローブは書き込んだ区間ごとに「全サンプルの絶対値が k 以下」「全画素の輝度が lo 以上 hi 以下」といった記述を保持し、その記述と使用中のパラメータから期待される区間を導く
3. 部品の実行はすべて、終了コード 0 で終わり、レポートに `verified` がある場合は `verified: true` でなければならない
4. フィクスチャは一時ディレクトリに書き、削除する。生成物はコミットしない。WAV のフィクスチャは、同じシードならどのマシンでも同じになる。H.264 のフィクスチャは libx264 のビルドに依存するため、バージョンを記録に含める（§8）
5. プローブの終了コード: 期待がすべて成り立てば 0、1つでも成り立たなければ 1、実行できなかった場合（ツールが無い、フィクスチャが壊れている）は 2。期待は次のとおり: 定義内の仕込みはすべて報告される。定義外の仕込みは既定値では1つも報告されない。定義外の仕込みは調整したパラメータではすべて報告される。想定外の報告は無い

## 4. silence

### 4.1 素材

- PCM WAV を1サンプルずつ書く。形式は u8、s16、s24、s32。チャンネル数は1または2。サンプルレートは 8000、22050、44100、48000、96000 Hz から生成器が選ぶ
- 仕込みの周りのプログラム（キャリア）は、全フレームの全チャンネルの絶対値がフルスケールの 5% から 50% に収まるノイズである。そのため、使用するどのしきい値でもキャリアのフレームは無音にならない
- 無音と判定されるサンプルの絶対値の上限は、しきい値 T dBFS、n ビットに対して k = floor(10^(T/20) × 2^(n−1))（既定の −60 dBFS では s16 で 32、s24 で 8388、s32 で 2147483、u8 で 0）。最小長は M = ceil(D × サンプルレート)

### 4.2 クラス

| クラス | 種別 | 仕込み | 調整したパラメータ |
|---|---|---|---|
| digital_zero | 定義内 | プログラムの途中に、M から 3M フレームのゼロ | |
| below_threshold_noise | 定義内 | 全サンプルが ±k 以内のノイズ（u8 を除く） | |
| at_threshold | 定義内 | 全サンプルの絶対値がちょうど k（u8 を除く） | |
| min_length | 定義内 | ちょうど M フレームのゼロ | |
| at_start / at_end | 定義内 | 区間がファイルの最初 / 最後のフレームに接する | |
| split_by_one_frame | 定義内 | 音のある1フレームで隔てられた2つの区間（仕込み2つ） | |
| whole_file | 定義内 | ファイル全体がゼロ | |
| one_frame_short | 定義外 | M − 1 フレームのゼロ | `--min-duration 1.9` |
| short_dropout_0.5s | 定義外 | 0.5 秒のゼロ | `--min-duration 0.25` |
| just_above_threshold | 定義外 | 全サンプルの絶対値がちょうど k + 1 | `--threshold -40` |
| noise_floor_-50dBFS | 定義外 | 全フレームが k + 1 から −50 dBFS のレベルまでのノイズ（u8 を除く） | `--threshold -45` |
| dc_offset | 定義外 | 信号は無く、フルスケールの 1% の一定のオフセットがある | `--threshold -35` |
| click_in_silence | 定義外 | ゼロの途中に音のあるフレームが1つ。前半も後半も M に届かない | `--min-duration 1.0`（前半と後半の両方が報告されなければならない） |
| one_channel_dropout | 定義外 | ステレオ: 片方のチャンネルがゼロで、もう片方はプログラムが鳴っている | なし: 定義は全チャンネルが無音であることを要求する |

仕込みの無いファイルも実行する。何も報告されてはならない。

## 5. black

### 5.1 素材

- プローブが書いた 4:2:0 の生ピクチャを libx264 でエンコードし、MP4 にする。サイズは 160x120 から 320x180。毎秒 24、25、30000/1001、30、50 ピクチャ。リミテッドレンジ、またはフルレンジ（`yuvj420p`、`color_range pc`、約3本に1本）。CRF は 18 または 23。エンコーダのオプションは8通り（B ピクチャの有無、B ピラミッド、短い GOP と長い GOP、オープン GOP、Baseline プロファイルと Main プロファイル）
- キャリアは輝度 100 から 220 の動く縞模様である。黒は輝度 16（リミテッドレンジ）または 0（フルレンジ）
- しきい値: リミテッドレンジでは T = 16 + floor(p × 219)、フルレンジでは floor(p × 255)（既定の p = 0.10 で 37 と 25）。輝度が T 以下の画素が全体の r 以上（既定 0.98）あるピクチャを黒とする。最小のピクチャ数は ceil(D × フレームレート) で、分数のまま誤差なく計算する

### 5.2 フィクスチャの確認

エンコードは非可逆なので、「仕込んだ内容」と「ファイルに入っている内容」が食い違う可能性がある。そこで、すべてのクリップを ffmpeg で一度デコードし（1スレッド、レンジ変換なし）、使用するパラメータの組ごとに、その画素から全ピクチャを分類し直す。1枚でも計画と違う分類になった場合、プローブは終了コード 2 で止まる。壊れたフィクスチャを見逃しとして数えないためである。この確認に使うデコーダは ffmpeg のもので、OMVA のものではない。

### 5.3 クラス

| クラス | 種別 | 仕込み | 調整したパラメータ |
|---|---|---|---|
| black_middle | 定義内 | プログラムの途中に、最小のピクチャ数以上の黒 | |
| min_length | 定義内 | ちょうど最小のピクチャ数 | |
| at_start / at_end | 定義内 | 区間が最初 / 最後のピクチャに接する | |
| split_by_one_picture | 定義内 | プログラムのピクチャ1枚で隔てられた2つの区間（仕込み2つ） | |
| at_threshold | 定義内 | 輝度がちょうど T の一様なピクチャ | |
| noisy_black | 定義内 | 黒から輝度 12 段階以内のノイズ | |
| small_logo_0.5% | 定義内 | 黒の上に、ピクチャの 0.5% の明るい領域 | |
| dim_fade | 定義内 | 黒へのフェードと黒からのフェード。仕込みの範囲は明るさ 5% のピクチャと黒のピクチャで、明るさ 40% 以上のピクチャは範囲外 | |
| whole_file | 定義内 | クリップ全体が黒 | |
| one_picture_short | 定義外 | 最小のピクチャ数より1枚少ない | `--min-duration 1.9` |
| short_black_1s | 定義外 | 1秒の黒 | `--min-duration 0.5` |
| just_above_threshold | 定義外 | 輝度がちょうど T + 1 の一様なピクチャ | `--pixel-threshold 0.11` |
| dark_gray | 定義外 | T より輝度が 11 段階高い一様なピクチャ | `--pixel-threshold 0.2` |
| big_logo_5% | 定義外 | 黒の上に、ピクチャの 5% の明るい領域 | `--picture-ratio 0.9` |
| grainy_black | 定義外 | 黒から輝度 64 段階以内のノイズ | `--pixel-threshold 0.35` |
| flash_in_black | 定義外 | 黒の途中にプログラムのピクチャが1枚。前半も後半も 2 秒に届かない | `--min-duration 1.0`（前半と後半の両方が報告されなければならない） |

仕込みの無いクリップも実行する。何も報告されてはならない。

## 6. loudness

### 6.1 判定の規則

loudness は測定する部品であり、合否は判定しない。目標値は外から渡す（loudness 仕様 §4）。検出率を得るために、プローブは測定値へ次の宣言済みの規則を適用する:

- 目標 −23.0 LUFS、許容範囲 ±1.0 LU: |測定した統合ラウドネス − 目標| > 1.0 のとき、プログラムは**許容範囲外**
- 上限 −1.0 dBTP: 測定したトゥルーピーク > −1.0 のとき、プログラムは**上限超過**

目標と上限は、納品仕様が定める種類の値である。許容範囲の ±1.0 LU はプローブが独自に決めた値で、どの納品仕様から取ったものでもない。

### 6.2 正解

- 素材は正弦波なので、統合ラウドネスは閉じた式で求まる: L = −0.691 + 10·log10(チャンネルごとの a²/2 × G(f) の和)。a はピーク振幅、G(f) はその周波数での K 特性フィルタの電力ゲイン
- G(f) は BS.1770-5 Annex 1 の係数表（表1と表2、48 kHz 用）から計算する。ほかのサンプルレートでは、Hz で同じ周波数の同じ応答を使う。プローブは使用前に、この係数が 997 Hz で 0.691 dB のゲインになること、フルスケールの 997 Hz の正弦波が −3.01 LKFS になることを確かめる。どちらも勧告が係数について述べている内容である
- 静かな区間を含むプログラム: 250、500、1000、2000 Hz の正弦波を使う（100 ms ごとに整数個の周期が入る）。プローブは 100 ms のスロットごとの電力を計算し、100 ms 刻みの 400 ms ブロックを作り、BS.1770-5 Annex 1 のとおり絶対ゲート（−70 LKFS）と相対ゲート（−10 LU）を適用する
- トゥルーピーク: サンプルレートの 1/4、1/6、1/8 の周波数の正弦波を、すべての山に対して対称な位置でサンプリングする。トゥルーピークは振幅そのものであり、最大のサンプルは振幅の cos(π/4)、cos(π/6)、cos(π/8) 倍、つまり 3.01、1.25、0.69 dB 低い。正弦波の両端に 50 ms のフェードを付ける
- 形式は s16、s24、s32。チャンネル数は1または2。サンプルレートは 32000、44100、48000、96000 Hz（トゥルーピークのクラスは 44100、48000、96000 Hz）

### 6.3 クラス

| クラス | 種別 | 仕込み |
|---|---|---|
| too_loud | 定義内 | 一定の正弦波。目標より 1.3 から 7 LU 大きい |
| too_quiet | 定義内 | 一定の正弦波。目標より 1.3 から 7 LU 小さい |
| too_loud_between_quiet_passages | 定義内 | ゲーティングありの測定で目標より 1.3 から 2.5 LU 大きく、途中に 25 LU 静かな区間がある。ゲーティングの無いメーターでは、ほぼ目標どおりに読める |
| compliant | 適合 | 目標の ±0.7 LU 以内の一定の正弦波。異常と判定されてはならない |
| compliant_with_quiet_passages | 適合 | ゲーティングありの測定で ±0.7 LU 以内。静かな区間がある。異常と判定されてはならない |
| intersample_over | 定義内 | トゥルーピークが上限より 0.5 dB 以上高く、全サンプルは上限より低い |
| peak_compliant | 適合 | トゥルーピークが上限より 0.5 から 3 dB 低い。異常と判定されてはならない |
| marginal_intersample_over | 境界付近 | トゥルーピークが上限より 0.02 から 0.15 dB 高い（サンプルレートの 1/4）。記録するだけで、期待には含めない |
| marginal_under | 境界付近、適合 | トゥルーピークが上限より 0.02 から 0.15 dB 低い（サンプルレートの 1/4）。記録するだけで、期待には含めない |

最初の5クラスの全プログラムには、もう1つ期待がある: 測定した統合ラウドネスは、閉じた式の値から 0.01 LU 以内でなければならない。これは loudness 仕様 §3.2 に示した、これらのサンプルレートでの差の最大値であり、レポートの小数2桁目の刻みの半分を加えて判定する。この文書のバージョン 0.1 では上限が 0.10 LU だったため、§9.3 の誤りを見逃していた。

## 7. プローブの感度の確認

100% と報告するプローブに意味があるのは、壊れた部品に気づける場合だけである。結果を記録する前に、リポジトリの作業用コピー（コミットしていない）で、部品をわざと壊した8通りの変種をビルドし、それぞれに対してプローブを実行した。

| 壊した内容 | プローブの終了コード | プローブが検出した箇所 |
|---|---|---|
| silence: 最小長の比較を `>=` ではなく `>` にした | 1 | min_length: 仕込み 12 個が報告されない |
| silence: 最初のチャンネルだけを調べるようにした | 1 | one_channel_dropout: 想定外の報告が 12 個 |
| silence: しきい値を 1%（0.09 dB）高くした | 1 | just_above_threshold: 想定外の報告 |
| black: 画素の比較を `<=` ではなく `<` にした | 1 | at_threshold ほか: 部品自身の検証が `mismatch` で止まる |
| black: 最小の長さの比較を `>=` ではなく `>` にした（2つの走査の両方） | 1 | min_length: 仕込みが報告されない |
| loudness: 相対ゲートを外した | 1 | too_loud_between_quiet_passages: 閉じた式では -20.83 のところ、測定値が -22.98 LUFS |
| loudness: サンプルピークをトゥルーピークとして報告するようにした | 1 | intersample_over: 仕込み 20 個が報告されない |
| loudness: 定数を -0.691 ではなく -0.791 にした | 1 | 閉じた式との差 0.10 LU の上限。100 プログラムすべてで超えた |

8通りすべてを検出した。これが示すのは、プローブがこの8つの故障を検出できることであり、あらゆる故障を検出できることではない。

閉じた式との差の上限を 0.10 LU から 0.01 LU に変えたとき（2026-12-23）、loudness の変種をさらに2つ測定した。

| 壊した内容 | プローブの終了コード | プローブが検出した箇所 |
|---|---|---|
| loudness: 2段目のフィルタの分子を a₀ で割った（§9.3 の訂正前のコード） | 1 | 0.01 LU の上限。100 プログラムすべてで超えた |
| loudness: libebur128 と同じく、分子をどのサンプルレートでも 1、−2、1 にした | 1 | 0.01 LU の上限。100 プログラム中 39 で超えた。すべて 32000 Hz か 96000 Hz |

## 8. 記録した結果（2026-12-23）

環境: Linux（Ubuntu 24.04、x86-64）、rustc 1.97.0、Python 3.13.18、libx264 付きの ffmpeg 6.1.1-3ubuntu5。リポジトリの状態: main の `97ddb33` に loudness の訂正（loudness 仕様 v0.3）を加えたもの。コマンド: `python3 tests/detection/run_probe.py` を、`--only` で3つに分けて実行した。実行には数分かかる。プローブは終了コード 0 で終わった。

最初の結果は 2026-12-18 に main の `05a088b`（black v0.1 のマージ後）で記録した。割合はすべて同じだった。違うのは統合ラウドネスと閉じた式との差の行だけで、当時は min -0.052、mean -0.043、max -0.033 LU だった（§9.3）。

以下の表と箇条書きは、プローブの出力をそのまま載せたものである（英語）。列は左から、クラス（Class）、種別（Kind: in-definition は定義内、out-of-definition は定義外、compliant は適合、marginal は境界付近）、パラメータ（Parameters）、仕込んだ数（Planted）、報告された数（Reported）、期待（Expected: all は全部、none はゼロ、(measured) は記録のみ）。

出力の先頭行: `seed 20261218; python 3.13.18; ffmpeg version 6.1.1-3ubuntu5`

### 8.1 silence

| Class | Kind | Parameters | Planted | Reported | Expected |
|---|---|---|---|---|---|
| digital_zero | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| below_threshold_noise | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| at_threshold | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| min_length | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| at_start | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| at_end | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| split_by_one_frame | in-definition | defaults | 24 | 24/24 (100.0%) | all |
| whole_file | in-definition | defaults | 12 | 12/12 (100.0%) | all |
| one_frame_short | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| one_frame_short | out-of-definition | --min-duration 1.9 | 12 | 12/12 (100.0%) | all |
| short_dropout_0.5s | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| short_dropout_0.5s | out-of-definition | --min-duration 0.25 | 12 | 12/12 (100.0%) | all |
| just_above_threshold | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| just_above_threshold | out-of-definition | --threshold -40 | 12 | 12/12 (100.0%) | all |
| noise_floor_-50dBFS | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| noise_floor_-50dBFS | out-of-definition | --threshold -45 | 12 | 12/12 (100.0%) | all |
| dc_offset | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| dc_offset | out-of-definition | --threshold -35 | 12 | 12/12 (100.0%) | all |
| click_in_silence | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |
| click_in_silence | out-of-definition | --min-duration 1.0 | 12 | 12/12 (100.0%) | all |
| one_channel_dropout | out-of-definition | defaults | 12 | 0/12 (0.0%) | none |

- in-definition plants reported: 108/108 (100.0%)
- out-of-definition plants reported with the defaults: 0/84 (0.0%)
- out-of-definition plants reported with the adjusted parameter: 72/72 (100.0%)
- component runs: 264; reported items that no plant accounts for: 0

### 8.2 black

| Class | Kind | Parameters | Planted | Reported | Expected |
|---|---|---|---|---|---|
| black_middle | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| min_length | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| at_start | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| at_end | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| split_by_one_picture | in-definition | defaults | 16 | 16/16 (100.0%) | all |
| at_threshold | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| noisy_black | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| small_logo_0.5% | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| dim_fade | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| whole_file | in-definition | defaults | 8 | 8/8 (100.0%) | all |
| one_picture_short | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| one_picture_short | out-of-definition | --min-duration 1.9 | 8 | 8/8 (100.0%) | all |
| short_black_1s | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| short_black_1s | out-of-definition | --min-duration 0.5 | 8 | 8/8 (100.0%) | all |
| just_above_threshold | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| just_above_threshold | out-of-definition | --pixel-threshold 0.11 | 8 | 8/8 (100.0%) | all |
| dark_gray | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| dark_gray | out-of-definition | --pixel-threshold 0.2 | 8 | 8/8 (100.0%) | all |
| big_logo_5% | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| big_logo_5% | out-of-definition | --picture-ratio 0.9 | 8 | 8/8 (100.0%) | all |
| grainy_black | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| grainy_black | out-of-definition | --pixel-threshold 0.35 | 8 | 8/8 (100.0%) | all |
| flash_in_black | out-of-definition | defaults | 8 | 0/8 (0.0%) | none |
| flash_in_black | out-of-definition | --min-duration 1.0 | 8 | 8/8 (100.0%) | all |

- in-definition plants reported: 88/88 (100.0%)
- out-of-definition plants reported with the defaults: 0/56 (0.0%)
- out-of-definition plants reported with the adjusted parameter: 56/56 (100.0%)
- component runs: 200; reported items that no plant accounts for: 0

### 8.3 loudness

| Class | Kind | Parameters | Planted | Reported | Expected |
|---|---|---|---|---|---|
| too_loud | in-definition | target -23.0 LUFS ± 1.0 LU | 20 | 20/20 (100.0%) | all |
| too_quiet | in-definition | target -23.0 LUFS ± 1.0 LU | 20 | 20/20 (100.0%) | all |
| too_loud_between_quiet_passages | in-definition | target -23.0 LUFS ± 1.0 LU | 20 | 20/20 (100.0%) | all |
| compliant | compliant | target -23.0 LUFS ± 1.0 LU | 20 | 0/20 (0.0%) | none |
| compliant_with_quiet_passages | compliant | target -23.0 LUFS ± 1.0 LU | 20 | 0/20 (0.0%) | none |
| intersample_over | in-definition | ceiling -1.0 dBTP | 20 | 20/20 (100.0%) | all |
| peak_compliant | compliant | ceiling -1.0 dBTP | 20 | 0/20 (0.0%) | none |
| marginal_intersample_over | marginal | ceiling -1.0 dBTP | 20 | 20/20 (100.0%) | (measured) |
| marginal_under | marginal, compliant | ceiling -1.0 dBTP | 20 | 0/20 (0.0%) | (measured) |

- in-definition plants reported: 80/80 (100.0%)
- compliant programmes judged as anomalies: 0/60 (0.0%)
- component runs: 180; reported items that no plant accounts for: 0

- loudness too_loud_between_quiet_passages: without gating the same programmes would read min -0.651, mean +0.023, max +0.956 LU from the target
- loudness compliant_with_quiet_passages: without gating the same programmes would read min -2.739, mean -1.998, max -1.178 LU from the target
- loudness: integrated, measured minus closed form over 100 programmes: min -0.012, mean -0.001, max +0.011 LU
- loudness intersample_over: the largest sample was over the ceiling in 0 of 20 programmes
- loudness: true peak at rate/4, measured minus planted over 55 programmes: min -0.004, mean +0.001, max +0.005 dB (BS.1770-5 gives -0.169 dB as the largest under-read of 4x oversampling at this frequency)
- loudness: true peak at rate/6, measured minus planted over 11 programmes: min -0.005, mean -0.000, max +0.005 dB (BS.1770-5 gives -0.075 dB as the largest under-read of 4x oversampling at this frequency)
- loudness: true peak at rate/8, measured minus planted over 14 programmes: min -0.002, mean +0.001, max +0.005 dB (BS.1770-5 gives -0.042 dB as the largest under-read of 4x oversampling at this frequency)

2026-12-18 には `--seed 7`（別の素材）でも実行し、すべてのクラスで同じ割合になった。2026-12-23 には繰り返していない。

まとめ:

| 部品 | 定義内の仕込みのうち報告された数 | 定義外の仕込みのうち既定値で報告された数 | 同じ仕込みのうち調整したパラメータで報告された数 | 想定外の報告 |
|---|---|---|---|---|
| silence | 108/108 (100.0%) | 0/84 (0.0%) | 72/72 (100.0%) | 264 回の実行で 0 |
| black | 88/88 (100.0%) | 0/56 (0.0%) | 56/56 (100.0%) | 200 回の実行で 0 |
| loudness | 80/80 (100.0%) | （該当なし） | （該当なし） | 適合するプログラム 60 本のうち異常と判定されたのは 0 |

## 9. 分かったこと

### 9.1 定義内の仕込みはすべて、境界まで正確に報告された

silence と black では、「報告された」に先頭と末尾の次の番号の一致を要求しているので、上の割合は境界が正確だった割合でもある。仕込んでいないものを報告した実行は無かった。

### 9.2 既定のパラメータでは検出されない範囲

定義外のクラスは、定義のとおり、既定値では 0% である。これが既定のパラメータの実際の意味であり、次の欠陥を検出したい利用者はパラメータを渡す必要がある:

- silence: 2 秒より短い音切れ。音のあるフレーム1つで分断され、どちらの部分も 2 秒に届かない無音。全フレームが −60 dBFS を上回るもの（−50 dBFS のノイズフロア、フルスケールの 1% の一定のオフセット）。ステレオファイルの片方のチャンネルだけの音切れ。最後のものにはパラメータが無い。定義が全チャンネルの無音を要求するためである
- black: 2 秒より短い黒。ピクチャ1枚で分断された黒。しきい値より輝度が1段階高い一様なピクチャ、暗いグレー。ピクチャの 5% の明るい領域がある黒。強い粒状ノイズ
- 調整したパラメータでは、これらの仕込みはすべて正確に報告された

### 9.3 loudness が BS.1770-5 の閉じた式より約 0.04 LU 低く出ていた（2026-12-23 に訂正）

- 2026-12-18 の測定では、100 本の正弦波プログラムで、測定した統合ラウドネスから閉じた式の値を引いた差は −0.052 から −0.033 LU、平均 −0.043 LU だった。これとは別に、48 kHz のフルスケールの 997 Hz 正弦波（s24、20 秒）は、1チャンネルで −3.05 LUFS、2チャンネルで −0.04 LUFS と出た。勧告は1チャンネルについて −3.01 LKFS と述べている。差は 32000、44100、48000、96000 Hz で同じだった
- 原因: loudness 仕様 v0.2 の §3.2 は、2段目のフィルタ（ハイパス）の分子を b₀ = 1/a₀、b₁ = −2/a₀、b₂ = 1/a₀ と定めており、測定コードの2つのコピー（`src/loudness.rs` と `src/analyze.rs`）はどちらもそれに従っていた。BS.1770-5 の表2は b₀ = 1.0、b₁ = −2.0、b₂ = 1.0 である。表2の分母に対して、分子 1、−2、1 の通過域ゲインは 20·log10(4 / (1 + 1.99004745483398 + 0.99007225036621)) = +0.0433 dB であり、a₀ で割るとちょうどこのゲインが無くなる。定数 −0.691 は、このゲインを持つフィルタに対して定義されている
- 影響: 0.04 LU は小数1桁の刻み（0.1 LU）より小さく、このプローブではどの判定も変えなかった（仕込んだプログラムは許容範囲の端から 0.3 LU 離してある）
- どのテストも失敗しなかった理由: 受け入れテストの許容差は 0.2 LU、このプローブの上限は 0.10 LU だった。また、最も近い比較対象である ffmpeg の loudnorm も、別の理由で同じくらい低い値を出す（loudness 仕様 §8）
- 訂正: loudness 仕様 v0.3 は、48 kHz では表2の分子そのものとし、ほかのサンプルレートでも通過域ゲインを同じに保つ。2つの部品はどちらもこれに従っている。両方の部品の単体テストで、フィルタが表1・表2と一致することと、32000、44100、48000、96000 Hz で −3.01 になることを確かめる。このプローブの上限も 0.01 LU にした。測定した差は −0.012 から +0.011 LU になり、このうち ±0.005 はレポートの丸めによる

### 9.4 トゥルーピーク

- トゥルーピークのプログラム 80 本すべてで、測定値と仕込んだ値の差は ±0.005 dB 以内だった（レポートは小数2桁）。3つの周波数すべてで同じである。BS.1770-5 は、これらの周波数での 4 倍オーバーサンプリングの読み取り不足の上限を 0.169、0.075、0.042 dB としており、測定した誤差はそれよりずっと小さい
- その結果、境界付近のクラスもここでは正しく判定された（0.02 dB という小さな超過を 20 本中 20 本報告し、誤判定は 20 本中 0 本）。ただし、これらのクラスは周波数を1つだけ使い、サンプルの位相も測定に最も有利なものなので、その大きさの超過一般についての結論ではない
- intersample_over の 20 本すべてで、最大のサンプルは上限より低かった。サンプルだけを見るメーターでは1本も報告されなかったことになる

## 10. この測定の限界

- 素材は合成したものである。割合が示すのは、これらの構成に対する部品の動作であり、実際の番組素材が各種類の欠陥をどのくらい含むかではない
- black は、1つの libx264 ビルドが出力した H.264 を、小さいピクチャサイズで測定した。ほかのエンコーダ、1080p 以上、インターレース素材（バックエンドが受け付けない）は測定していない
- loudness は定常的な正弦波で測定した。音声、音楽、ノイズは使っていない。LRA、モーメンタリー、ショートタームの値は対象外。約 15 秒より長いファイルは無い。モノラルとステレオだけである（部品がそれ以外を受け付けない）
- 閉じた式は、ほかのサンプルレートでも、BS.1770-5 の 48 kHz の応答を Hz で同じ周波数に対して使っている
- BS.1770-5 の本文は、取得ツールを通して読んだもので、手元の写しで読んだものではない。転記の裏付けは次のとおり: 係数表、定数 −0.691、−3.01 LKFS という値は、別々に転記した3つの記述であり、プローブは起動のたびに、この3つが互いに矛盾しないことを確かめる
- 試行はクラスごとに 8 から 20 回である。8 回で 100% という割合から言えるのは、大きな故障が無いことまでで、数%の頻度で起きる故障が無いことまでは言えない。この結果の根拠になるのは、境界の完全一致という基準と §7 の感度の確認である
- マシン1台、OS 1種類だけで測定した

## 11. 実行方法

```
python3 tests/detection/run_probe.py                 # すべて
python3 tests/detection/run_probe.py --only silence  # 部品を1つだけ
python3 tests/detection/run_probe.py --seed 7        # 別の素材
python3 tests/detection/run_probe.py --keep          # 作業ディレクトリを残す
```

部品を変更したら、プローブをもう一度実行し、日付、シード、各バージョンを残したまま、§8 を新しい出力に置き換える。

## 変更履歴

- 0.2（2026-12-23）: §9.3 の loudness の誤りを訂正した（loudness 仕様 v0.3）。§6.3 の上限を 0.10 LU から 0.01 LU に変え、それで検出できるようになった誤ったフィルタ2つを §7 に加え、§8 に新しい実行の結果を記録した
- 0.1（2026-12-18）: 最初のバージョン。方法、感度の確認、最初に記録した結果、分かったこと
