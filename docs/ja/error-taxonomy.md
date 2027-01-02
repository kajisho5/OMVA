# OMVA エラー分類レジストリ

| 項目 | 内容 |
|---|---|
| 文書名 | OMVA エラー分類レジストリ |
| 版 | 0.14-draft（2027-01-02） |
| 状態 | **ドラフト・未公開**。OMVA 家族のエラー分類体系の単一の正本として、Fable レビュー（2026-12-07）指摘 #1 への対応として起草した |
| 参照実装 | なし。本書は分類体系の定義であり、特定の実装の実挙動には従わない。各部品の実装は、各部品仕様と本書の両方に従う |
| 参照する文書 | 全体設計 v0.3（§2.1 原則4「失敗は分類して返す」）、probe 契約仕様 0.4、ムービーモデル仕様 v0.6、第2段仕様（remux）v0.4、cut / extract / join 部品仕様 v0.2、decode 契約仕様 0.5、loudness 部品仕様 v0.5、silence 部品仕様 v0.2、映像デコードバックエンド契約仕様 0.5、frame 契約仕様 0.3、analyze 契約仕様 0.5、black 契約仕様 0.3 |

## 1. この仕様の位置づけ

- 本書は、OMVA 家族の全ての部品が使う**エラー分類体系（カテゴリとコード）の単一の正本**である。カテゴリの意味論、コードの定義、リトライ可否は本書だけが定義する。各部品仕様は、本書に登録されたコードを参照し、その部品での発生条件を定義するだけであり、コードの意味を部品仕様が再定義したり、未登録のコードを発行したりしてはならない
- 起草の経緯: 従来、分類体系の全体像は probe 契約仕様 §9 が「参考」として非網羅に示すだけで、体系全体の仕様化は「別文書で扱う」と先送りされていた。その別文書が存在しないまま後続仕様が各自に新コードを発行し、同一概念への別コード（`decode_required` と `requires_video_decode`）、同名コードの発生条件の相違（`unsupported_codec`）、カテゴリ帰属の drift（書き込み失敗の `write_failed` と `io_error` への畳み込み）が現実に発生した（Fable レビュー指摘 #1・#3・#24・#30・#32・#39）。本書はその正本として、これらを §5 の決定で解消する
- 適合の名乗り: 部品仕様および実装が「OMVA のエラー分類に従う」とは、本書の版を指定して、その版の台帳（§4）に登録されたカテゴリ・コードだけを使い、各コードを本書の定義どおりの意味で使うことをいう
- 規範表現: 本仕様で「**なければならない**」「**してはならない**」と書いた規定は適合の必須条件である。「**出力される**」「**省略される**」は適合実装の観測可能な挙動を定義する
- 本書が扱わないもの: 失敗時の出力ファイルの扱い（削除するか残すか）は分類体系ではなく各部品の契約事項であり、本書では定義しない。検証失敗時のファイル処理の家族共通化は別途の課題である（Fable レビュー指摘 #4）

## 2. 共通の枠組み

### 2.1 エラーの返し方

- 処理の失敗は、標準エラーに次の形の JSON を1行（末尾に改行）で返す（レポートの `--format` の値によらず常に JSON）:

```
{"error":{"code":"<コード>","category":"<カテゴリ>","message":"<人間向けの説明>"}}
```

- 契約に含まれるのは **category、code、終了コード** である。message は人間向けの説明であり、その文面は契約に含まれない（実装が変えてよい）。ただし §5 の決定で message への記載が義務付けられた事項（例: 解消手段が無いことの明示）は、その限りで契約に含まれる
- エラーは、フィールド `details` をもう1つ持つことがある。トラックの番号や許される範囲など、失敗の詳細をプログラム向けに示すオブジェクトである。省略できる。どのコードで返し、どのフィールドを持つかは、各部品仕様が定める。失敗の種類を区別するために、呼び出し側が `details` を必要とするようにしてはならない
- 成功時は構造化エラーを返さない。失敗時にレポート（標準出力）は返さない（部品仕様が別に定める場合を除く）
- **失敗は全て、この形で返す。** 部品自身の欠陥（`internal_error`）や、レポートを書き出せない場合（`write_failed`）も同じである。部品は、§2.2 以外の終了コードで終わってはならず、その失敗について標準エラーにほかのものを書いてはならない。例外は、オペレーティングシステムがプロセスを終わらせる場合である（メモリやスタックを使い切った場合、シグナルを受けた場合）
- **失敗した実行は、出力を残さない。** それまでに書いたものは一時ファイルであり、削除する。唯一の例外は、出力ファイルが完成した後にレポートを書き出せない場合である。ファイルは検証済みなので、そのまま残る

### 2.2 終了コード

| 状況 | 終了コード |
|---|---|
| 成功 | 0 |
| 処理の失敗（構造化エラー） | 1 |
| 引数の構文ミス（usage エラー） | 2 |

- 終了コードはこの3値に固定する。カテゴリごとに終了コードを分けてはならない（§5 決定 D7）。失敗の種類の区別は category と code で行う
- usage エラーも、ほかのエラーと同じ形で返す（§2.1）。カテゴリとコードはどちらも `usage` とする。0.11 までは1行のテキストで、プログラムからは読めなかった。usage エラーの発生条件（引数の構文ミスの列挙）は各部品仕様が定義する

### 2.3 コードが現れる場所

- コードは次の2か所に現れる:
- **全体エラー**: 部品全体の失敗として §2.1 の形で返されるもの
- **節内**: analyze のように部分結果を返す部品で、節や要素の `unavailable` の理由として現れるもの。節内コードは全体エラーにはならない
- どちらの場所に現れても、コードの意味は本書の定義と同一でなければならない。台帳（§4）の「使用部品」欄に、節内で現れる場合はその旨を明記する
- どの部品も、同じ理由で全体エラーとして返しうるコードが2つある: `not_unicode` と `internal_error`。部品仕様では繰り返さない

### 2.4 リトライ可否の表記

台帳の「リトライ」欄は次の語彙で書く:

| 表記 | 意味 |
|---|---|
| 不可 | 同じ入力・同じ引数では必ず同じ失敗になる。再試行してはならない |
| 可（引数を直す） | 引数・パラメータを変更すれば成功しうる |
| 可（前提処理） | 指定された前提処理（デコード等）を先に実行すれば成功しうる |
| 可（条件を変える） | deadline の延長、処理の分割など、実行条件を変えれば成功しうる |
| 原因による | 失敗の原因（ディスク空き、権限等）を解消すれば成功しうる。同一条件での再試行は無効 |
| 自動再試行不可 | 失敗ではない、または呼び出し側の意思によるもの。自動で再試行してはならない |

### 2.5 すべての結果の先頭

どのレポートとエラーにも、返した部品を書く。結果を保存しておく呼び出し側が、後から読めるようにするためである。

| フィールド | 意味 |
|---|---|
| component | 部品の名前。呼び出すときの名前と同じ |
| version | OMVA のバージョン |
| output_version | 出力形式のバージョン。整数で、現在は 1 |

- **JSON**: レポートの最初のメンバー `"omva": { "component": "cut", "version": "0.1.0", "output_version": 1 }`。エラーでは、同じメンバーが `error` の後に続く
- **XML**: ルート要素の3つの属性。ほかの属性より前に置く
- **CSV**: 最初の行 `omva,<component>,<version>,<output_version>`
- output_version は、フィールドの削除、名前の変更、意味の変更があったときに上げる。フィールド、行、要素を加えただけでは上げない。したがって、**呼び出し側は知らないものを読み飛ばさなければならない**
- レポートをファイルへ書く部品（`analyze --output`）は、そのファイルにも先頭を書く
- **どのレポートも `verified: true` と `checks` を持つ。** checks は比べたものの一覧で、それぞれに name、expected、actual、ok がある。どの検査があるかは部品仕様が定める。検査に合わないレポートは返さない（§3.6）。CSV では、検査ごとに `check,name,expected,actual,ok` の行を1つ出し、最後の行を `verified,true` とする。XML の `verified` は、ルート要素の属性である。例外は share の操作のうち、ジョブの状態を変えるか返すだけのもの（take、done、give-up、reopen、status）に限る

## 3. カテゴリの定義

カテゴリは次の7つに限る。新カテゴリの新設は本書のメジャー変更でのみ行う（§6）。

### 3.1 usage（引数の構文ミス）

- **意味**: 呼び出しの引数そのものの形が壊れている（位置引数の個数、未知のオプション、値の欠落、値の文法違反）。入力データにも処理にも到達していない失敗
- **返し方**: コード `usage` のエラーと終了コード 2（§2.2）。`details` には、正しい呼び出しの書式を示すフィールド `usage` が必ずある。message に理由を書くのは、確かな場合だけとする。引数が無い場合と、部品に無いオプションが渡された場合である
- **リトライの原則**: 引数を直せば再試行できる

### 3.2 io_error（入出力の失敗）

- **意味**: ファイル・デバイス・出力先など、入出力そのものの失敗。入力の読み取り失敗、出力先の状態に起因する失敗（既存である、入力と同一である）、出力の書き込み失敗、実行基盤（バックエンド内部）の失敗で他に分類できないものを含む
- **帰属の決定**: `output_exists` と `output_is_input` は本カテゴリに置く。理由: 出力先の状態はファイルシステムの状態であり、引数の値そのものの不正ではない（同じ引数でも、時刻や他プロセスの動作により成否が変わる＝入出力の状態に依存する失敗である）。引数で解消できることは帰属を変える根拠にならない（Fable レビュー指摘 #1 の論点への回答）
- **リトライの原則**: コードごとに異なる（台帳参照）。同一条件での再試行が有効なことは少ない

### 3.3 unsupported_format（対応範囲に無い）

- **意味**: 入力（または要求）の形式・コーデック・構成が、その部品の対応範囲に無い。入力が「壊れている」のではなく「扱えない」場合に使う。対応形式であることを前提に読んで構造が壊れていた場合は corrupt_file であり、両者を混同してはならない
- 前提処理で解消できる場合は、その誘導のためのコード（`decode_required`）を本カテゴリに置く
- **リトライの原則**: 同じ入力では不可。前提処理で解消するコードはその限りでない

### 3.4 corrupt_file（入力の破損）

- **意味**: 入力が対応形式であることを前提に読んだ結果、その形式の構造・構文・宣言に反している（破損している）。宣言された範囲の超過、必須要素の欠落、ヘッダ値の不正、ビットストリームの構文違反を含む
- **リトライの原則**: 同じ入力では不可

### 3.5 invalid_argument（引数・要求の不正）

- **意味**: 入力データではなく、呼び出しの引数・要求パラメータが不正である。値の範囲外、要求の構造の不正（空、0、列挙外）を含む。入力データが正常でも起こりうる失敗であり、corrupt_file と区別する
- usage（§3.1）との線引き: 引数の「形」が壊れている場合は usage、「形は正しいが値が領域外・構造として不正」な場合は invalid_argument とする
- **リトライの原則**: 引数・要求を直せば再試行できる

### 3.6 verification_failed（検証の失敗）

- **意味**: 処理自体は実行できたが、その正しさを保証できない失敗。出口検証（再測定・再導出との突合）の不一致、目標への到達不能、検証手段自体の実行不能、部品が実行中に自分の処理に対して行う検査の失敗（`internal_error`）を含む
- **帰属の決定**: `target_unreachable`（目標と制約が両立しない）は本カテゴリに置く。理由: 到達可能性の判定は、正規化の出口検証（再測定による突合）の中で行われる性質のものであり、「処理は走ったが、宣言した目標どおりの成果物を保証できない」という本カテゴリの意味論に含まれる（Fable レビュー指摘 #1 の論点への回答）
- **リトライの原則**: 同一条件では不可。決定的な処理では同じ不一致が再現する。mismatch は実装の欠陥の疑いとして扱う。ただし、部品仕様が、入力自体の矛盾を原因として挙げている場合を除く（decode: 時刻がサンプルレートと合わない）

### 3.7 aborted（打ち切り）

- **意味**: 処理が完了する前に打ち切られた。deadline の超過と、呼び出し側による取り消しを含む。取り消しは失敗ではない（呼び出し側の意思であり、入力も処理も悪くない）
- 新設の理由: deadline 超過と取り消しを io_error に置くと、「io_error は入出力の失敗」という意味論が崩れ、カテゴリでリトライ可否を判断する原則（全体設計 §2.1 原則4）に反する（Fable レビュー指摘 #30）。§5 決定 D2 で確定する
- **リトライの原則**: timeout は条件を変えれば再試行できる。cancelled は自動再試行してはならない

## 4. コードの台帳

- 本節が、OMVA 家族で使えるコードの全てである。ここに無いコードを使ってはならない
- 各コードの「定義」は本書が所有する（意味の正本）。「発生条件の要旨」は家族共通の発生条件の骨格であり、部品ごとの具体的な発生条件は各部品仕様が本書の定義の特殊化として定義する（§5 決定 D6）
- 「導入元」は、そのコードを最初に定義した文書である。以後の変更は本書の変更履歴で追う

### 4.1 io_error

| code | 定義 | 発生条件の要旨 | リトライ | 使用部品 | 導入元 |
|---|---|---|---|---|---|
| file_not_found | 指定されたパスが存在せず、読み取りが「存在しない」で失敗した | 入力パスが存在しない | 不可 | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze | probe 仕様 |
| io_error | 読み取りの失敗で、他のコードに分類できないもの（カテゴリ名と同名の受け皿コード） | パスが通常ファイルを指していない（ディレクトリ、名前付きパイプ、デバイス）、権限が無い、その他の読み取り失敗 | 原因による | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze | probe 仕様 |
| input_changed | 部品が読んでいる間に、入力が変わった | 読み終えたときのサイズが、開いたときと違う。誰かがまだ書き込んでいる | 可（条件を変える）: ファイルが完成した後 | probe | 本書（0.12） |
| output_exists | 出力先が既に存在し、上書きの許可（`--overwrite`）が無い | 出力先が既存である | 可（引数を直す） | remux / cut / extract / join / convert / decode / share / loudness / frame / analyze | 第2段仕様 |
| output_is_input | 出力先が入力ファイルと同一である | 出力パスが入力と同一である | 可（引数を直す） | remux / cut / extract / join / convert / decode / share / loudness / frame / analyze | 第2段仕様 |
| write_failed | 出力の書き込み中に発生した入出力の失敗 | 書き込み中の I/O 失敗（ディスク不足、権限、書き込み先の消失等）。読み手がいなくなった等の理由で、レポートを標準出力に書けない場合も含む | 原因による | 全部品（§5 決定 D3 で家族共通化） | 第2段仕様 |
| backend_failure | バックエンド内部の失敗で、他のいずれのコードにも分類できないもの | OS フレームワークのエラー等、バックエンド内部で発生した失敗 | 不可 | 映像デコードバックエンド | バックエンド契約仕様 |

### 4.2 aborted

| code | 定義 | 発生条件の要旨 | リトライ | 使用部品 | 導入元 |
|---|---|---|---|---|---|
| timeout | 指定された deadline を超過したため、処理を打ち切った | deadline_ms の超過を AU 境界等で検出した | 可（条件を変える） | 映像デコードバックエンド | バックエンド契約仕様（io_error から移行） |
| cancelled | 呼び出し側の取り消しにより、処理を打ち切った。失敗ではない | 取り消しの合図を境界で検出した | 自動再試行不可 | 映像デコードバックエンド | バックエンド契約仕様（io_error から移行） |

### 4.3 unsupported_format

| code | 定義 | 発生条件の要旨 | リトライ | 使用部品 | 導入元 |
|---|---|---|---|---|---|
| unsupported_format | 形式の判定で、いずれの対応形式にも該当しない（カテゴリ名と同名の受け皿コード） | 形式判定手順で該当なし。または、認識できるが、どの部品も読まない形式である（Ogg、AVI など。このとき `details` が形式の名前を示す）。部品の受理範囲外の入力形式・PCM 形式・チャンネル構成。サンプルレートやチャンネル数が途中で変わるストリーム（decode）。複数の番組や録画が入っているか、ストリームが途中で変わるか、始められる所が無いトランスポートストリーム（MPEG トランスポートストリーム仕様 §3・§5・§6） | 不可 | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze（節内でも使う） | probe 仕様 |
| unsupported_track_type | 対応できない種別のトラックが入力に含まれている | ヒントトラック等、その部品が扱えないトラック種の存在。字幕、チャプター、タイムコード、時刻つきメタデータはコピーする。cut と join は、サンプルがトラックの先頭から数えた時刻を持つ字幕（`stpp`）を拒否する | 不可 | remux / cut / join / convert | 家族（probe 仕様 §9 の参考記載） |
| unsupported_combination | コーデックと格納先コンテナの組み合わせが成立しない | 部品が作り直さないボックスなしには格納できないサンプル（暗号化）であるか、ファイルが音声のフレームを数えており、それを含むパケットを数えていない（古い QuickTime の音声）。Matroska のファイルが暗号化されているか、ムービーで表せない部分を持つ（Matroska 仕様 §3・§4・§6）。トランスポートストリームのストリームが暗号化されている | 不可 | probe / remux / cut / extract / join / convert / decode / frame / black / faults / analyze | 第2段仕様 |
| no_streams | 映像・音声トラックが1つも無い | 対象トラックの本数が 0 | 不可 | remux / cut / extract / join / convert | 第2段仕様 |
| no_audio_track | 音声トラックが無い | 音声を必要とする処理・節に対して、音声ストリームが存在しない | 不可 | extract / decode / share / convert / analyze（節内） | 家族（probe 仕様 §9 の参考記載） |
| no_video_track | 映像トラックが無い | 映像を必要とする処理に対して、映像トラックが存在しない | 不可 | frame / black / convert | frame 仕様 |
| decode_required | 処理に必要なデコード済みデータが得られていない。前提としてデコードが必要である | loudness / silence: MP4/MOV、MP3、FLAC、AC-3、つまり decode が読む形式が直接渡された。それ以外の形式は unsupported_format になる。extract: 出力に WAV ファイルが指定された。または、節の導出にデコード済みデータ（画素・サンプル）が必要だが得られていない | 可（前提処理）。ただし解消手段が未実装の場合は、その旨を message で明示しなければならない | loudness / silence / extract / analyze（節内） | loudness / silence 仕様（§5 決定 D1 で定義を一般化） |
| unsupported_codec | 対象のコーデックが、その部品（または選択可能なバックエンド）の対応範囲に無い | バックエンド: codec を宣言するバックエンドが存在しない。frame / black: 対象サンプルの stsd エントリの fourcc が `avc1` でない。decode: 音声トラックが AAC、FLAC、AC-3、E-AC-3 のどれでもない。analyze（節内）: 同上。remux / cut / join / convert: コピーする Matroska やトランスポートストリームのトラックのコーデックに、MP4 のサンプルエントリが無い。または、トラックのコーデックを出力の形式が持てないか、その形式では書き出せない（containers-spec.md §8）。convert: 要求されたコーデックの置き場所が、出力の形式に無い（convert 仕様 §4.7、§5.9） | 不可 | 映像デコードバックエンド / remux / cut / join / frame / black / faults / decode / share / convert / analyze（節内） | バックエンド契約仕様（§5 決定 D6 で意味を統一） |
| unsupported_profile | 対象のプロファイルが、その部品（または全バックエンド）の対応範囲に無い | バックエンド: profile_idc を宣言するバックエンドが存在しない（選択規則の第2段）。decode: audioObjectType が AAC-LC でない | 不可 | 映像デコードバックエンド / decode / share / convert / analyze（節内） | バックエンド契約仕様 |
| unsupported_chroma_format | 対象のクロマ形式を覆うバックエンドが存在しない | chroma_format_idc を宣言するバックエンドが存在しない（第3段） | 不可 | 映像デコードバックエンド（frame / black / convert へ伝播する） | バックエンド契約仕様 |
| unsupported_bit_depth | 対象のビット深度を覆うバックエンドが存在しない | luma / chroma のビット深度を宣言するバックエンドが存在しない（第4段） | 不可 | 映像デコードバックエンド（frame / black / convert へ伝播する） | バックエンド契約仕様 |
| dimensions_exceeded | 符号化フレーム寸法が全バックエンドの宣言上限を超える | 寸法が全バックエンドの max_width / max_height を超える（第5段） | 不可 | 映像デコードバックエンド | バックエンド契約仕様 |
| interlaced_not_supported | インターレース形式に対応していない | frame_mbs_only_flag = 0 のストリームを宣言するバックエンドが存在しない。サンプルに片方のフィールドしか無い。または、convert がインターレースの画像をエンコードすることになる | 不可 | 映像デコードバックエンド（frame / black / convert へ伝播する） | バックエンド契約仕様 |
| inter_frame_not_supported | ランダムアクセス専用のバックエンドに対する要求に、IDR でない AU が含まれている | random_access_only のバックエンドへの要求に非 IDR の AU が含まれる | 不可 | 映像デコードバックエンド（frame へ伝播する） | バックエンド契約仕様 |
| non_idr_start_not_supported | 要求の最初の AU が IDR AU でなく、復号の開始点がない | random_access_only でないバックエンドへの要求で、（復号順で）最初の AU が IDR AU でない。要求より前の参照ピクチャはバックエンドから参照できない | 不可 | 映像デコードバックエンド（frame / black / convert へ伝播する） | バックエンド契約仕様 |
| unsupported_color_matrix | 色変換で対応できない色行列が指定されている | matrix_coefficients が色変換の対応範囲に無い。または、プレーンが G、B、R なのに色差サンプルが 4:4:4 より少ない。convert では、コーデックがほかの色を必要とするのに、行列が 1、5、6、9 のどれでもない場合も含む | 不可 | frame、convert | frame 仕様 |
| requires_video_decode | `decode_required` に統合した（§5 決定 D1）。再利用してはならない | （analyze 0.1 がシーン節で使用していた） | — | analyze 0.1 のみ（旧版） | analyze 仕様（廃止） |
| no_samples | ファイルにトラックの記述はあるが、処理するサンプルが無い | メディアセグメントのない初期化セグメントのように、どのトラックにもサンプルが無い。extract / decode / frame / black: 選択したトラックにサンプルが無い。decode / frame / black: ファイルがどのサンプルも再生しない | 不可 | remux / cut / extract / join / convert / decode / share / frame / black / faults / analyze（節内） | ムービーモデル仕様 |
| external_media_data | トラックのメディアが、入力の参照する別のファイルにある | 使用中のデータ参照が自己完結でなく、別のファイルを指している | 不可 | probe / remux / cut / extract / join / convert / decode / share / frame / black / faults / analyze | ムービーモデル仕様 |
| missing_frame_rate | ストリームが、1秒あたりの画像の数を示していない | コンテナの無い H.264、H.265、H.266、AV1 のストリームに、フレームレートが無いか、時計はあっても等間隔の約束が無い。時計から計算した値を `details.likely_rate` に載せる | 可（`remux --input-rate`） | ムービーを読む全部の部品 | containers-spec.md §9 |
| unsupported_edit_list | トラックの編集リストが、部品の再現できない方法でメディアを再生する | 1.0 以外の速度で再生する部分がある。decode: 休止と繰り返しの部分によって、メディアより 24 時間を超えて長くなる場合も含む。remux / cut / extract / join / black / analyze: 繰り返しの部分によって、表示されるサンプルの数がトラックのサンプル数より数百万多くなる場合も含む。remux / cut / extract / join / convert: 出力の形式に編集リストが無く（containers-spec.md §8）、隠す画像があるか、トラックが複数の部分をつないだものである場合も含む | 不可 | remux / cut / extract / join / convert / decode / share / frame / black / faults / analyze（節内） | decode 仕様 |
| unsupported_output | 要求された種類のファイルを、その部品は書けない | decode: 出力パスが `.wav` で終わらない。share: `.srt` でも `.vtt` でも終わらないか、そのファイル形式では書き表せないテキストがある。remux / cut / extract / join / convert: 出力パスが、書き出せない形式の拡張子（`.flac`、`.wav`、`.wmv` など）で終わる。frame: 出力パスが、書き出せない画像形式の拡張子で終わるか、JPEG での透明な画像のように、形式が持てない画像である | 可（引数を直す） | decode / share / remux / cut / extract / join / convert / frame | decode 仕様、matroska-spec.md §8、frame 仕様 §7 |
| unsupported_sample_rate | サンプルレートが、その部品の対応範囲に無い | AudioSpecificConfig の指標が予約値であるか、標準の表に無いサンプルレートである | 不可 | decode / share / convert / analyze（節内）/ エンコードバックエンド | decode 仕様、エンコードバックエンド仕様 |
| unsupported_channel_config | チャンネルの構成が、その部品の対応範囲に無い | AAC の channelConfiguration が 1 でも 2 でもない。3 チャンネル以上の音をエンコードする（convert）、または測定する（analyze） | 不可 | decode / share / convert / analyze（節内）/ エンコードバックエンド | decode 仕様、エンコードバックエンド仕様 |
| unsupported_frame_length | 1フレームのサンプル数が、その部品の対応範囲に無い | 1フレームが 960 サンプルの AAC | 不可 | decode / share / convert / analyze（節内） | decode 仕様 |
| unsupported_element | ビットストリームが、その部品の復号しない要素を使っている | AAC の CCE・LFE・PCE 要素、HEVC のストリームで、デコーダにない要素、AV1 のタイルリスト | 不可 | decode / share / convert / analyze（節内） / frame / black / faults / convert（HEVC。映像デコードバックエンドから伝播する） | decode 仕様 |
| unsupported_prediction | ビットストリームが、その部品の復号しない予測を使っている | AAC の predictor_present | 不可 | decode / share / convert / analyze（節内） | decode 仕様 |
| unsupported_gain_control | ビットストリームが、その部品の復号しないゲイン制御を使っている | AAC の gain_control_present | 不可 | decode / share / convert / analyze（節内） | decode 仕様 |
| unsupported_extension | ビットストリームに、復号しないと音声が不完全になる拡張が含まれている | AAC の fill 要素にある SBR のデータ（HE-AAC）。HEVC の範囲拡張・画面コンテンツ拡張・多層拡張のうち、デコーダにないツール | 不可 | decode / share / convert / analyze（節内） / frame / black / faults / convert（HEVC。映像デコードバックエンドから伝播する） | decode 仕様 |
| unsupported_text_encoding | テキストファイルの文字コードが、部品の読めるものではない | UTF-8 でも、バイト順マークつきの UTF-16 でもない字幕ファイル。文字コードはファイルに書かれておらず、推測を誤ると文字が変わる | 不可 | convert / share | convert 仕様 |
| unsupported_font | フォントファイルが、部品の描ける種類ではない | `CFF2` のアウトラインか、`CFF ` のまれな種類のアウトライン、ビットマップだけのフォント、バリアブルフォント、フォントでないファイル | 可（別のフォント） | convert | convert 仕様 |
| unsupported_script | テキストに、1文字ずつ並べるだけでは描けない文字がある | 文字の姿や順序が変わる文字、右から左へ書く文字、記号の付く文字。メッセージに行番号を示す | 不可 | convert | convert 仕様 |

### 4.4 corrupt_file

| code | 定義 | 発生条件の要旨 | リトライ | 使用部品 | 導入元 |
|---|---|---|---|---|---|
| truncated | 宣言された範囲・長さが実データの終端を超えている、またはファイルが途中で切れている | ボックス範囲・終端の超過、チャンク終端の超過、長さプレフィックスが残量を超える、サンプルやフレームがファイルの終わりを超える、トランスポートストリームのパケットが欠けている | 不可 | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / バックエンド / frame / black / faults / analyze（節内でも使う） | probe 仕様 |
| invalid_header | ヘッダ・構造の前提が成り立っていない（値の不正、形式の前提違反） | ボックスサイズがヘッダ未満、WAV ヘッダの値が不正、バージョン値の不正、時刻計算の整数超過等 | 不可 | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze（節内でも使う） | probe 仕様 |
| missing_required_box | 形式上必須のボックス・チャンクが存在しない | MP4 系で `moov` が無い、WAV で `fmt ` または `data` チャンクが無い、avcC が無い、esds が無い、トランスポートストリームに番組のテーブルが無い等 | 不可 | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze（節内でも使う） | probe 仕様 |
| no_audio_frames | 音声形式と判定されたが、有効なフレームが1つも見つからない | ファイルが ID3 タグで始まるが、その後ろに読めるものが無い。または、MPEG オーディオが、ストリームについての情報を持つフレームだけでできている | 不可 | probe / decode / share / loudness / silence / analyze | probe 仕様 |
| invalid_bitstream | ビットストリームが、対象コーデックの構文に反している | H.264 の構文違反（長さ 0 の NAL、SPS の構文違反、参照先の不在等）、AAC の構文違反（構成と合わないチャンネル要素、使えない位置にあるコードブック、範囲外のスケールファクタ等）、または MP3 の構文違反（2つのフレームの間にある、どこにも属さないバイト、正しくありえないメインデータ）、FLAC の誤り（フレームや音全体のチェックサムの不一致、順番どおりに続かないフレーム等） | 不可 | 映像デコードバックエンド / decode / share / convert / analyze（節内、デコード失敗の伝播先として参照） | バックエンド契約仕様 |
| invalid_subtitles | 字幕ファイルが構文に違反している | 時刻の無いブロック、数として読めない時刻、開始より前の終了、字幕が1つも無いファイル。メッセージに行番号を示す | 不可 | convert / share | convert 仕様 |
| invalid_font | フォントファイルが構文に違反している | ファイルの外にあるテーブル、途中で終わっているアウトライン、自分自身を部品とするグリフ | 不可 | convert | convert 仕様 |
| invalid_job | ジョブのフォルダが壊れているか、ジョブのフォルダではない | `job.txt` または結果のファイルが無いか、そこに書かれたダイジェストと一致しないか、読めない。メッセージにファイル名を示す | 不可 | share | share 仕様 |
| no_keyframe | 0.8 で廃止。サンプルの無いトラックのコードは `no_samples`（unsupported_format）であり、キーフレームを必要とする部品は無くなった。再利用してはならない | （frame と black の 0.2 が、選択トラックにサンプルまたはキーフレームが無い場合に使っていた） | — | frame 0.2 と black 0.2 のみ（旧版） | frame 仕様（廃止） |

### 4.5 invalid_argument

| code | 定義 | 発生条件の要旨 | リトライ | 使用部品 | 導入元 |
|---|---|---|---|---|---|
| invalid_range | 引数の値が、許容範囲の外にある、または数値として解釈できない | 目標値・閾値・時刻等のパラメータが範囲外、または数値でない | 可（引数を直す） | loudness / silence / frame / black / faults / cut / convert / share | loudness / silence 仕様 |
| range_out_of_bounds | 指定された範囲が、入力の範囲を超えている | 切り出し範囲等が入力の終わりより後から始まるか、範囲内でどのトラックも何も再生しない。share: 字幕が、その対象の音の終わりより後から始まる。メッセージに行番号を示す | 可（引数を直す） | cut / convert / share | 家族（probe 仕様 §9 の参考記載） |
| track_out_of_range | 指定されたトラック番号が、対象トラックの数を超えている | `--track` が対象トラック数を超える | 可（引数を直す） | remux / frame / black / extract / decode / share / convert | 家族（probe 仕様 §9 の参考記載） |
| incompatible_streams | 結合・連結の対象同士で、ストリームの仕様が一致しない | コーデック・寸法・サンプルレート・タイムスケール・パラメータセット等が入力間で一致しない | 不可 | join | 家族（probe 仕様 §9 の参考記載） |
| too_few_inputs | 入力の数が、処理に必要な最小数を満たさない | 連結対象が1つしか無い等 | 可（引数を直す） | join | 家族（probe 仕様 §9 の参考記載） |
| not_unicode | 引数が Unicode のテキストではない | 引数（多くはファイル名）に、UTF-8 ではないバイトが含まれる（Windows では、対になっていないサロゲート）。そのような名前は、レポートに書けない | 可（引数を直す） | 全部品 | 本書 |
| invalid_request | 要求の構造が不正である（値の欠落・0・列挙外の数値等） | access_units が空、timescale が 0、config の sps / pps が空、nal_length_size が列挙外。codec の値の未定義は含まない（§5 決定 D5）。エンコーダ: 実行できない設定 | 可（引数を直す） | 映像デコードバックエンド / エンコードバックエンド / convert / share | バックエンド契約仕様 |
| invalid_filter | 要求のフィルタが正しくない | フィルタの名前・引数・値・時刻が使えない、またはこの動画には使えない（フィルタ仕様 §6）。メッセージで使えるものを示す | 可能（引数を直す） | convert | フィルタ仕様 |
| unknown_claim | 要求された担当番号が存在しない | 要求が示す区間の担当番号を、誰も取っていない。または、担当番号として読めないテキストである | 可（引数を直す） | share | share 仕様 |
| job_not_finished | 結果の無い区間がジョブに残っている | 結果をまとめようとしたが、空いている区間、作業中の区間、または保留の区間がある。メッセージと `details` に一覧を示す | 可（作業が終わった後） | share | share 仕様 |
| missing_characters | 要求されたフォントに、テキストのすべての文字があるわけではない | グリフの無い文字、または空白でないのにグリフにアウトラインの無い文字がある。メッセージに文字と行番号を示す | 可（別のフォント） | convert | convert 仕様 |
| text_too_long | テキストが画像に収まらない | 同時に表示されるものと合わせて、画像の高さの 90 % を超える字幕。メッセージに行番号を示す | 可（テキストを直す） | convert | convert 仕様 |

### 4.6 verification_failed

| code | 定義 | 発生条件の要旨 | リトライ | 使用部品 | 導入元 |
|---|---|---|---|---|---|
| mismatch | 出口検証（再測定・再導出との突合）が一致しなかった | 検証項目が1つでも外れたか、書いたファイルを読み返せなかった。decode: 入力が示す時刻が、そのサンプルレートと矛盾する場合も含む | 不可 | probe / remux / cut / extract / join / convert / decode / share / loudness / silence / frame / black / faults / analyze（節内でも使う） | 第2段仕様 |
| target_unreachable | 宣言した目標と制約が両立せず、到達できない | 目標 Integrated と True Peak 天井が両立しない等、実行前または出口の判定で到達不能と分かった。convert では、要求された `--qp` でエンコードすると、描き込んだ文字が読めなくなる場合も含む。整数のコーデックがフルスケールを超えたものを多く切り、ラウドネスが変わる場合も含む | 可（引数を直す） | loudness / convert | loudness 仕様 |
| internal_error | 部品が前提にしている規則が成り立たないことを、部品自身が見つけて止まった | 部品の中の検査が失敗した。計算が数の範囲を超えたか、データの範囲の外を読もうとした。これは常に部品の欠陥である。message に、ソースコードの場所を書く | 不可 | 全部品 | 本書 |
| probe_unavailable | 検証のための再測定・再導出（検証手段）が実行できなかった | 出口の再測定、または内部の再導出が実行できなかった。検証手段の内訳（外部 probe の実行か内蔵の再計算か）は問わない（§5 決定 D4） | 原因による | loudness / analyze | loudness 仕様 |

### 4.7 usage

| code | 定義 | 発生条件（要旨） | リトライ | 使用部品 | 初出 |
|---|---|---|---|---|---|
| usage | 引数が、部品の定める書式に合わない | 足りない引数や知らない引数がある、または値が文法に合わない。条件は、各部品仕様の §2.2 か、コマンドラインについての節が定める | 可（引数を直す） | 全部品 | 本書（0.12） |

## 5. 既知の drift の解消決定

本節の決定は規範である。各部品仕様への反映は §7 の移行手順で行う。

### D1. `decode_required` への統一（`requires_video_decode` の廃止）

- 「デコード済みデータが必要」という概念のコードは `decode_required` に統一する。analyze 仕様がシーン節のために新設した `requires_video_decode` は廃止し、再利用を禁止する（台帳 §4.3 に廃止コードとして記録する）
- これに伴い、`decode_required` の定義を「圧縮データがデコードを経ずに渡された」場合から、「処理に必要なデコード済みデータが得られていない」場合へ一般化する（台帳 §4.3 の定義が正である）
- 根拠: (1) 概念は1つであり、部品ごとに別コードがあると、呼び出し側（AI）が部品別の分岐を強いられ、分類の目的（原則4: リトライ判断を速くする）に反する。(2) 音声か映像か、の区別はコードではなく message で表す。(3) analyze のシーン節は節内コードとしての使用であり、節内でも全体エラーでも意味が同一という §2.3 の原則と整合する
- 付随する義務: `decode_required` が「先に decode 部品を通せば解消する」場合と「解消手段（基盤）が未実装」の場合とでは、呼び出し側の取るべき行動が異なる。後者の場合、実装はその旨（前提となる基盤が未実装であること）を message で明示しなければならない。前者の場合、message には先に通すべき処理が分かるように書くことが望ましい

### D2. カテゴリ `aborted` の新設（timeout / cancelled の移行）

- 新カテゴリ `aborted` を新設し（§3.7）、バックエンド契約仕様が io_error に置いていた `timeout` と `cancelled` を aborted へ移す
- `backend_failure` は io_error に残す。理由: バックエンド内部の失敗は「処理の実行基盤が失敗した」という入出力に準ずる失敗であり、打ち切り（aborted）とも入力の性質（unsupported / corrupt）とも異なる。分類できない内部失敗の受け皿として io_error の同名コードとは別に専用コードを維持する
- 根拠: 取り消しは失敗ではなく、deadline 超過は入出力の失敗でもない。これらを io_error に置くと、カテゴリ単位のリトライ判断（例: 「io_error は再試行候補」）が誤作動する（Fable レビュー指摘 #30）

### D3. 書き込み失敗の統一（`write_failed`）

- 書き込み中の I/O 失敗のコードは `write_failed`（io_error）に統一する。第2段仕様の新設を家族共通の決定として確定する
- frame 仕様・loudness 仕様が「io_error コードに書き込み失敗を含む」としている現行の畳み込みは、移行時に改める。読み取り失敗の受け皿である io_error コードに、書き込み失敗を含めてはならない
- analyze 仕様には書き込み失敗の規定自体が無かったため、`--output` への書き込み失敗として `write_failed` を移行時に追加する（Fable レビュー指摘 #24 への対応を含む）

### D4. `probe_unavailable` の定義の一般化

- `probe_unavailable` の定義を「検証のための再測定・再導出（検証手段）が実行できなかった」に一般化し、1つの定義に固定する。検証手段の内訳（外部 probe の実行、内蔵の再計算）は定義に含めない
- この定義のもとで、loudness の「出口の再測定（probe）が実行できなかった」と analyze の「§12 の再導出が実行できなかった」は、いずれも同じコードの正しい特殊化である。コード名と意味の乖離（Fable レビュー指摘 #32）は、定義側を一般化することで解消する
- 発生しうるかどうかは部品ごとに異なる（検証が内蔵処理のみで構成され、独立に失敗しえない部品では発生しない）。部品仕様は、自部品でこのコードが発生しうるかを発生条件として明記する

### D5. 構造検証と選択規則の順序（invalid_request と unsupported_codec）

- バックエンド契約における検証の順序を「要求の構造検証 → バックエンドの選択規則」に固定する。構造が不正な要求は、選択規則を評価する前に `invalid_request` で返さなければならない
- codec の値が「本仕様で未定義の値」であることは、`invalid_request` の発生条件から削除する。構文的に成立するが未定義の codec 値は、一律に `unsupported_codec` とする
- 根拠: 未知のコーデックへの対処は「対応するバックエンドが無い＝未対応」であり、その意味論は unsupported_format に属する。「要求の書き方が壊れている」（invalid_argument）と「対応していない」（unsupported_format）では呼び出し側の分岐が異なるため、意味で分ける（Fable レビュー指摘 #39 への対応）

### D6. 同名コードの意味統一モデル

- コードの意味は本書が1つだけ定義する。部品仕様は、その部品での発生条件を、本書の定義の**特殊化**として定義してよいが、本書の定義に反する発生条件を付けてはならない
- 適用例: `unsupported_codec` は本書の定義「対象のコーデックが、その部品（または選択可能なバックエンド）の対応範囲に無い」のもとで、バックエンド（宣言するバックエンドの不在）・frame（stsd の fourcc が avc1 でない）・analyze（音声が aac でない）の各発生条件を持つ。これらは互いに矛盾せず、いずれも同じ意味の特殊化である（Fable レビュー指摘 #1 の同名コード条件相違への対応）

### D7. 終了コードの固定

- 終了コードは §2.2 の3値（0 / 1 / 2）に固定し、verification_failed を含む全ての構造化エラーは終了コード 1 とする
- これにより、第2段仕様 §9 の分岐6（検証不一致時の終了コードを 1 に統一するか別コードにするか）は「1 に統一」で解消する。失敗の種類の区別は終了コードではなく category / code で行う。理由: 終了コードで分岐させると、カテゴリの追加のたびに呼び出し側の分岐が増え、分類体系の拡張と呼び出し側の安定が両立しない

### D8. カテゴリ帰属の確定（output_exists / target_unreachable）

- `output_exists` / `output_is_input` の io_error 帰属と、`target_unreachable` の verification_failed 帰属を、本書の決定として確定する。根拠は §3.2 と §3.6 に記した
- 今後、帰属の変更は本書のメジャー変更としてのみ行う

## 6. 新規コードの追加手続き

- **登録が先、参照は後**: 部品仕様は、本書に登録されていないコードを使ってはならない。新コードが必要になった場合は、まず本書へ登録し（本書の版を上げる）、その後に部品仕様がそのコードを参照する。部品仕様の起草と同時に登録する場合も、登録内容は本書側に先に確定させる
- **登録に必要な項目**: category、code、定義、発生条件の要旨、リトライ可否（§2.4 の語彙）、現れる場所（全体エラー / 節内）、使用部品、導入元（起草する部品仕様の名）。台帳（§4）の列と一致する
- **命名規則**: code は小文字の snake_case とする。登録の際は、台帳全体に対して同義の既存コードが無いことを確認しなければならない（同義の別名の新設は drift の再発であり、禁止する）。カテゴリ名と同名のコードは、そのカテゴリの受け皿コード専用に限る（前例: `io_error`、`unsupported_format`）
- **カテゴリの新設**: 既存の7カテゴリのいずれの意味論にも収まらない場合に限り、本書のメジャー変更として行う。部品仕様がカテゴリを新設することはできない
- **意味の変更と廃止**: 既存コードの定義・カテゴリ帰属・リトライ可否の変更、およびコードの廃止は、本書のメジャー変更としてのみ行う。廃止したコード名を、別の意味で再利用してはならない（廃止コードは台帳に「廃止」として残す）
- **部品仕様のエラー節の書き方**: 各部品仕様のエラー節は、次の2欄で構成する:
  1. **参照コード一覧**: 本書から参照するコードと、その部品での発生条件（本書の定義の特殊化）。節番号ではなく「OMVA エラー分類レジストリ (版) §4.x」の書式で本書を参照する
  2. **本仕様で新規に定義するコード**: その部品仕様の起草と同時に本書へ登録したコードの一覧（登録済みであることの宣言）。登録が済んでいないコードをこの欄に書いてはならない

## 7. 各部品仕様への適用（移行手順）

移行は次の手順で行う:

1. 本書 0.1 の内容を確定する（本書の起草がこの段にあたる）
2. 各部品仕様は、次回の改版時にエラー節を §6 の2欄形式へ書き換え、本書への参照書式を「OMVA エラー分類レジストリ (版) §4.x」に統一する。あわせて §5 の各決定（D1〜D5）を、その仕様の該当箇所へ反映する
3. 実装の追随は仕様の改版後に行い、乖離と解消の経緯は各部品仕様の「既知の乖離と決定事項」の節（probe 仕様 §11 の形式）で記録する

適用順序の提案: probe（最も参照される正本の参照元）→ 第2段（remux）→ loudness / silence → バックエンド / frame → analyze。

仕様ごとの主な移行作業:

| 仕様 | 主な移行作業 |
|---|---|
| probe | §9 の「参考（probe の範囲外）」段落を削除し、本書への参照に置き換える。§13 の未決事項「分類体系全体の仕様化」は本書の起草により解消したものとして記録する |
| 第2段（remux） | §8 の「truncated ほか」を完全列挙に改める。remux が返しうる corrupt_file のコードは `truncated` / `invalid_header` / `missing_required_box` に限る（MP3 専用の `no_audio_frames` は返さない。Fable レビュー指摘 #31 への対応）。§9 分岐6 は D7 により解消したものとして記録する |
| loudness | §7 冒頭の「probe 仕様 §6 の体系」という誤った節番号の参照を、本書への参照に置き換える。`probe_unavailable` の発生条件を D4 の定義に合わせる。書き込み失敗を io_error から `write_failed` へ分離する（D3） |
| silence | §7 の参照書式（節番号なし）を本書への参照に統一する |
| バックエンド | §9 の `timeout` / `cancelled` を aborted カテゴリへ移す（D2）。`invalid_request` の発生条件から codec の未定義値の条項を削除し、§5 に先立つ構造検証の順序を明記する（D5）。§14 の未決事項「カテゴリ帰属」は本書により解消したものとして記録する |
| frame | 書き込み失敗を io_error コードから `write_failed` へ分離する（D3） |
| analyze | `requires_video_decode` を `decode_required` に置き換える（D1）。§14 に `write_failed`（`--output` への書き込み失敗）を追加する（D3）。`probe_unavailable` の発生条件を D4 の定義に合わせる |

## 8. バージョニング方針

- 本書の版は `メジャー.マイナー` で表す（本書は 0.14-draft）
- **マイナーを上げる変更**: コードの追加、発生条件の要旨の明確化（意味が変わらない範囲）、使用部品の追加など、既存の利用者が壊れない変更
- **メジャーを上げる変更**: カテゴリの新設、既存コードの定義・意味の変更、カテゴリ帰属の変更、リトライ可否の変更、コードの廃止、終了コードの変更
- 既存コードの意味を変えるくらいなら、新しいコードを切ることを優先する（利用者のエラーハンドリングを黙って壊さない）
- 状態の遷移: draft（起草・未公開）→ published（公開。以後は上記の変更管理に従う）→ superseded（新版に置き換え）。draft の間は予告なく変わりうるが、変更点は本書末尾の変更履歴に残す
- 部品仕様は、参照する本書の版をエラー節に明記する。本書の版と部品仕様の版は独立に進む

## 9. 未決事項

1. **本書のガバナンスとライセンス**: 登録の承認を誰がどう行うかの手続きと、文書のライセンスは未定である（probe 仕様 §13 と共通の未決）。提案: draft の間は「部品仕様の改版と同時に登録し、本書の変更履歴に起草元を残す」運用とし、published 化の時点で承認手続きを定める
2. **登録していなかった decode の4つのコード**: 0.6 で解決した。decode 仕様は、コードを本書に登録しないまま起草された。0.4 では、独自の意味を持つコードを登録した。残る4つは、登録済みコードの別名であり、§6 が禁じている。decode は、仕様のバージョン 0.4 から、代わりに登録済みのコードを返す。`read_failed` の代わりは `file_not_found` または `io_error`、`invalid_data` の代わりは `invalid_bitstream` または `no_audio_frames`、`missing_decoder_config` の代わりは `missing_required_box`、`selected_audio_stream_missing` の代わりは `mismatch` である。この4つの名前を再び使ってはならない
3. **message への機械可読な補足情報**: 0.4 で、省略できるフィールド `details`（§2.1）として解決した。フィールドはコードごとに異なる。トラックの番号や許される範囲などに共通の名前が必要かは、返す部品が増えた時点で決める
4. **節内コードの名前空間**: 現行は全体エラーと節内で同一の台帳を使い、「現れる場所」で区別する（本書の決定）。節内専用コードが増えた場合は、名前空間の分離を再検討する

## 変更履歴

- 0.14-draft 訂正（2027-01-02）: `unsupported_codec`、`unsupported_color_matrix`、`target_unreachable` に、convert のほかのコーデックによる条件を加えた（convert 仕様 0.17）。コード、カテゴリ、終了コードは変わらない
- 0.14-draft（2027-01-02）: コンテナの無いストリームのために `missing_frame_rate`（unsupported_format）を登録した（containers-spec.md §9）
- 0.13-draft 訂正（2027-01-02）: さらに12のコンテナと18の画像形式を書き出す（containers-spec.md §8、frame 契約仕様 0.11）。`unsupported_codec`、`unsupported_edit_list`、`unsupported_output` に、それに伴う条件を加えた。コード、カテゴリ、終了コードに変更は無い
- 0.13-draft（2027-01-02）: convert のフィルタのために `invalid_filter`（invalid_argument）を登録した（フィルタ仕様 0.1）
- 0.12-draft 訂正（2027-01-02）: AVI、FLV、Ogg、MPEG プログラムストリーム、MXF、AIFF、CAF、AU、RF64、GIF、WebP、JPEG 2000 を読むようになり（containers-spec.md、image-spec.md）、これらは `unsupported_format` ではなくなった。コード、カテゴリ、終了コードは変えていない
- 0.12-draft 訂正（2027-01-02）: JPEG と PNG を読む（image-spec.md）。`frame` は、書き出せない画像形式の名前に `unsupported_output` を返す。これまでは、その名前で PNG を書いていた。時間を必要とする部品は、画像1枚だけのファイルに `unsupported_format` を返す。コード、カテゴリ、終了コードは変わらない
- 0.12-draft 訂正（2027-01-02）: `frame` と `convert` は、バックエンドがデコードする色差形式をすべて受け付け、自分では `unsupported_chroma_format` を返さなくなった。`unsupported_color_matrix` に、それに伴う条件を加えた。コード、カテゴリ、終了コードは変えていない
- 0.12-draft 訂正（2027-01-02）: AC-3、E-AC-3、フレームだけのファイルを読むようになった（ac3-spec.md）。remux、cut、extract、join、convert は、書き出せない形式の名前を指定されたとき `unsupported_output` を返す。これまでは、その名前で MP4 を書いていた。コード、カテゴリ、終了コードは変えていない
- 0.12-draft 訂正（2027-01-01）: FLAC を読むようになった（flac-spec.md）。上の各コードに、それに伴う条件を加えた。コード、カテゴリ、終了コードは変えていない
- 0.12-draft（2027-01-01）: すべてのレポートとエラーの先頭に、部品、バージョン、出力形式のバージョンを書く（§2.5）。usage エラーを JSON で返す。新しいコード `usage` を登録した（§3.1、§4.7）。新しいコード `input_changed`（§4.1）は、probe が返す。probe は `mismatch` も返すようになった。終了コードは 2 のままである
- 0.12-draft 訂正（2027-01-01）: 新しい部品 faults（faults 仕様 0.1）を「使用する部品」に加えた。調べられないものがあっても実行のエラーにはせず、unsupported_format のコードを `not_examined` の理由の前に書く。コード、カテゴリ、終了コードは変えていない
- 0.12-draft 訂正（2027-01-01）: `frame`、`black`、`convert` が HEVC をデコードする（映像デコードバックエンド契約仕様 0.13）。`unsupported_extension` と `unsupported_element` に、それに伴う条件を加え、バックエンドのコードを返す部品の名前を書いた。コード、カテゴリ、終了コードは変えていない
- 0.12-draft 訂正（2027-01-02）: `frame`、`black`、`faults` がインターレースの H.264 をデコードする（映像デコードバックエンド契約仕様 0.16）。`interlaced_not_supported` に、それに伴う条件を加えた。H.264 のスライスグループは、`backend_failure` ではなく `unsupported_element` になる。コード、カテゴリ、終了コードは変えていない
- 0.12-draft 訂正（2027-01-02）: `frame`、`black`、`convert` が VP8 と MPEG-2 をデコードする（映像デコードバックエンド契約仕様 0.15）。`interlaced_not_supported` に、それに伴う条件を加えた。コード、カテゴリ、終了コードは変えていない
- 0.12-draft 訂正（2027-01-01）: `frame`、`black`、`convert` が AV1 と VP9 をデコードする（映像デコードバックエンド契約仕様 0.14）。`unsupported_element` と `unsupported_chroma_format` に、それに伴う条件を加えた。コード、カテゴリ、終了コードは変えていない
- 0.11-draft 訂正（2027-01-01）: MP4/MOV を読む部品では、MPEG トランスポートストリームが `unsupported_format` ではなくなった（ムービーモデル仕様 0.9）。上の各コードに、それに伴う条件を加えた。コード、カテゴリ、終了コードは変えていない
- 0.11-draft 訂正（2027-01-01）: `unsupported_codec`、`unsupported_combination`、`unsupported_edit_list` に、ムービーを Matroska や WebM のファイルへ書けない条件を加えた（Matroska 仕様 0.2 §8.3）。コード、カテゴリ、終了コードは変わらない
- 0.11-draft 訂正（2027-01-01）: MP4/MOV を読む部品では、Matroska と WebM のファイルが `unsupported_format` ではなくなった（ムービーモデル仕様 0.8）。`unsupported_combination`、`unsupported_codec`、`track_out_of_range` に、これらの形式と `remux --without` で生じる条件を加えた。コード、カテゴリ、終了コードは変わらない
- 0.11-draft 訂正（2026-12-26）: `CFF ` のアウトラインを持つフォントは、まれな種類を除いて `unsupported_font` ではなくなった（convert 仕様書 0.5）。コード、カテゴリ、終了コードは変わらない
- 0.11-draft（2026-12-26）: 1つのジョブを複数のエージェントに分担させる部品 share のために、コードを3件登録した（share 仕様 0.1）: `invalid_job`（corrupt_file）、`unknown_claim` と `job_not_finished`（invalid_argument）。share が使うコードの「使用部品」に share を加えた。`unsupported_output` と `range_out_of_bounds` に、share での発生条件を書き加えた
- 0.10-draft（2026-12-25）: convert が画像に描き込む字幕のために、コードを5件登録した（convert 仕様 0.4）: `unsupported_font` と `unsupported_script`（unsupported_format）、`invalid_font`（corrupt_file）、`missing_characters` と `text_too_long`（invalid_argument）
- 0.9-draft（2026-12-25）: convert が読む字幕ファイルのために、コードを2件登録した: `unsupported_text_encoding`（unsupported_format）と `invalid_subtitles`（corrupt_file）。convert（convert 仕様 0.1）を、使うコードの「使用部品」に加えた。`invalid_request` は convert も返す（エンコーダが書けないビットレートのとき）
- 0.8-draft 訂正（2026-12-25）: `unsupported_track_type` は、字幕、チャプター、タイムコード、時刻つきメタデータには使わなくなり（cut と join での TTML（`stpp`）を除く）、extract はこのコードを返さなくなった。`unsupported_combination` は、コーデックに左右されなくなった（ムービーモデル仕様 0.7、第2段仕様 0.5）。コード、カテゴリ、リトライの値は変わらない
- 0.8-draft 訂正（2026-12-25）: `range_out_of_bounds` は、範囲内でどのトラックも何も再生しないことを意味する。これまで cut は、何も再生しないトラックが1つでもあれば、このコードを返していた（cut / extract / join 部品仕様 0.3）。コード、カテゴリ、終了コードは変わらない
- 0.8-draft（2026-12-24）: `no_keyframe` を廃止した。frame は、最も近いキーフレームではなく、ムービーが表示するピクチャを返すようになった。black は、もともとキーフレームを使っていない（frame 契約仕様 0.3、black 契約仕様 0.3）。サンプルの無いトラックのコードは、ほかの全部品と同じ `no_samples` になった。コードの廃止は、§8 によれば重大な変更である。メジャーバージョンが 0 のドラフトの中で行い、ここに記録する。`no_samples`、`external_media_data`、`unsupported_edit_list` の「使用部品」に frame と black を加え、最後のコードの概要に、ムービーモデル §4.4 の上限を加えた。カテゴリ・終了コードと、ほかのコードの定義は変えていない（53件、うち廃止2件）
- 0.7-draft（2026-12-24）: どの部品も返しうるコードを2件登録した: `not_unicode`（invalid_argument）と `internal_error`（verification_failed）。これまで、このような実行は終了コード 101 で終わり、メッセージは JSON ではなかった。§2.1 に、失敗は全て構造化エラーで返し、出力を残さないことと、残る例外を書いた。`write_failed` は、レポートを書き出せない場合も対象にし、「使用部品」を全部品にした。カテゴリ・終了コード・定義は変えていない（53件、うち廃止1件）
- 0.6-draft（2026-12-23）: decode と、analyze の音声のセクションが、ほかの部品と同じコードでファイルを読むようになった（decode 契約仕様 0.4、analyze 契約仕様 0.3）。「使用部品」に、`file_not_found`、`io_error`、`external_media_data`、`no_audio_frames` では decode を、`no_samples` では decode と analyze（節内）を、`mismatch` では analyze（節内）を加えた。`probe_unavailable` からは decode を除いた。`unsupported_format`、`no_samples`、`unsupported_edit_list`、`truncated`、`missing_required_box`、`invalid_bitstream`、`mismatch` の発生条件の要旨と、§3.6 のリトライの原則を明確にした。未決事項2は解決した。decode は、登録していないコードを返さなくなった。コードの追加は無く、カテゴリ・終了コード・定義・リトライ可否の変更も無い（51件。うち廃止1件）
- 0.5-draft（2026-12-23）: probe、loudness、silence、analyze の info セクションが、同じコードでファイルを読むようになった（probe 契約仕様 0.3）。「使用部品」に、`external_media_data` では probe と analyze を、`missing_required_box` と `no_audio_frames` では loudness と silence を加えた。loudness と silence は、decode が読む形式に対してだけ `decode_required` を返す。これまでは FLAC や Ogg などに対しても返し、それらを拒否する部品へ利用者を案内していた。`io_error`、`unsupported_format`、`unsupported_combination`、`decode_required`、`no_audio_frames` の発生条件の要旨を明確にした。コードの追加は無く、カテゴリ・終了コード・定義・リトライ可否の変更も無い（51件。うち廃止1件）
- 0.4-draft（2026-12-23）: コードを11件登録した。カテゴリは全て unsupported_format である。`no_samples` と `external_media_data`（ムービーモデル仕様 0.1）、`unsupported_edit_list`、`unsupported_output`、`unsupported_sample_rate`、`unsupported_channel_config`、`unsupported_frame_length`、`unsupported_element`、`unsupported_prediction`、`unsupported_gain_control`、`unsupported_extension`（decode 仕様 0.3。登録しないまま使っていた）。省略できるフィールド `details` を加えた（§2.1）。remux・cut・extract・join・decode・analyze の「使用部品」を補った。`unsupported_combination`・`decode_required`・`unsupported_codec`・`unsupported_profile`・`invalid_bitstream`・`range_out_of_bounds`・`incompatible_streams`・`mismatch` の発生条件の要旨を明確にした。`unsupported_profile` の定義は、バックエンドを持たない部品も含む表現にした。登録済みコードに置き換える decode のコード4件を、未決事項2に示した。カテゴリ、終了コード、リトライ可否の変更はない（51件。うち廃止1件）
- 0.3-draft（2026-12-18）: black 部品（black 契約仕様 0.1）を、black が使うコードの「使用部品」に追加した: `file_not_found`、`io_error`、`unsupported_format`、`no_video_track`、`unsupported_codec`、`non_idr_start_not_supported`（バックエンドから伝播）、`truncated`、`invalid_header`、`missing_required_box`、`no_keyframe`、`invalid_range`、`track_out_of_range`、`mismatch`。`unsupported_codec` と `no_keyframe` の発生条件の要旨に black の条件を追記した。コードの追加は無く、カテゴリ・終了コード・定義の変更も無い（40件。うち廃止1件）
- 0.2-draft（2026-12-18）: 新規コード `non_idr_start_not_supported`（カテゴリ unsupported_format、§4.3）を1件登録した。映像デコードバックエンド契約仕様 0.3 が、フレーム間（P / B スライス）デコードとあわせて導入する。random_access_only でないバックエンドへの要求で、最初の AU が IDR AU でない場合を表す。既存の `inter_frame_not_supported` の定義と意味は変えていない（§8 に従い、既存コードの意味を変えずに新しいコードを切った）。カテゴリ、終了コード、既存コードの変更はない（40件。うち廃止1件）
- 0.1-draft（2026-12-07）: 初版。Fable レビュー指摘 #1 への対応として、分類体系の単一の正本を起草した。仕様群に実在する全カテゴリ（7つ。うち aborted は新設）と全コード（39件。うち廃止1件）を洗い出して台帳化し、カテゴリの意味論とリトライ可否を定義した。drift の解消決定として、decode_required への統一（D1）、aborted の新設（D2）、write_failed の家族共通化（D3）、probe_unavailable の定義一般化（D4）、構造検証と選択規則の順序（D5）、同名コードの意味統一モデル（D6）、終了コードの固定（D7）、カテゴリ帰属の確定（D8）を規範として定めた。新規コードの登録手続き（§6）と、各部品仕様への移行手順（§7）を併せて規定した
