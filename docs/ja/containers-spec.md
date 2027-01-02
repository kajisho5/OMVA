# OMVA AVI・FLV・Ogg・MPEG-PS・MXF・AIFF・CAF・AU 仕様 v0.1 ドラフト

2027-01-02 作成。これらの形式のファイルを各部品がどう読むかと、その多くに入っている2種類の音声、つまりムービーの中の MP3 と、圧縮していない音声を、どう復号するかを定める。エラーコードは OMVA エラー分類レジストリのものを使う。

状態: ドラフト。参照実装は `src/avi_file.rs`、`src/flv_file.rs`、`src/ogg_file.rs`、`src/mpeg_ps_file.rs`、`src/mxf_file.rs`、`src/pcm_files_file.rs`（AIFF、AIFF-C、CAF、AU、RF64、BW64）、`src/byte_stream.rs`（スタートコードのある画像）、`src/sound.rs`（復号）である。

## 1. 設計

**どのファイルも、ムービーとして読む。** リーダーは、トラック、サンプル、時刻を MP4 のボックスで記述する。その先は、MP4 を読むコードそのものである（movie-model-spec.md §7）。そのため部品は、AVI ファイルを MP4 ファイルと同じ規則で扱い、出力も同じ方法で検証する。画像と音声のデータは元の場所に置いたままで、コピーは作らない。

ファイルの中身のうち、ムービーに引き継がないものは `left_out` に名前を載せる。内容が矛盾しているファイルや、途中で終わっているファイルはエラーにする。

## 2. 根拠

| 対象 | 出典 |
|---|---|
| AVI | Microsoft の [AVI RIFF File Reference](https://learn.microsoft.com/en-us/windows/win32/directshow/avi-riff-file-reference) と、そこからリンクされた構造体。OpenDML AVI File Format Extensions 1.02（https://www.jmcgowan.com/odmlff2.pdf） |
| FLV | Adobe の [Video File Format Specification 10.1](https://veovera.org/docs/legacy/video-file-format-v10-1-spec.pdf) Annex E |
| Ogg | [RFC 3533](https://www.rfc-editor.org/rfc/rfc3533)、[RFC 7845](https://www.rfc-editor.org/rfc/rfc7845)（Opus）、[RFC 9639](https://www.rfc-editor.org/rfc/rfc9639) §10.1（FLAC）、[Vorbis I](https://xiph.org/vorbis/doc/Vorbis_I_spec.html) |
| MPEG-PS | ITU-T H.222.0 §2.5。AC-3 は ETSI TS 102 366 |
| MXF | SMPTE ST 377-1、ST 378、ST 379-1、ST 381-1、ST 382、ST 390 と、SMPTE の登録簿 |
| AIFF、AIFF-C | Apple の [AIFF-C ドラフト 1991-08-26](https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AIFF/Docs/AIFF-C.9.26.91.pdf) |
| CAF | Apple の [Core Audio Format Specification 1.0](https://developer.apple.com/library/archive/documentation/MusicAudio/Reference/CAFSpec/CAF_spec/CAF_spec.html) |
| AU | マギル大学による形式の説明（https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/AU/AU.html） |
| RF64、BW64 | EBU Tech 3306、ITU-R BS.2088 |
| H.264 の画像の順序 | ITU-T H.264 §8.2.1 |
| MPEG-4 Visual の画像の順序と、スタートコード | ISO/IEC 14496-2 を説明した資料。規格の本文は開いていない |
| A-law と µ-law | ITU-T G.711 |
| 実際のファイル | ffmpeg 9.1 のファイル（§7）。カメラやレコーダーのファイルは入手できなかった |

MPEG-1 Systems（ISO/IEC 11172-1）の構文表の全体は読めなかった。古い形式のパケットは、それについての説明をもとに読む。

## 3. 対象のファイル

ファイル名ではなく、先頭のバイト列だけで判定する。`RIFF` でオフセット 8 が `AVI `、`FLV` でバージョン 1、`OggS`、パックヘッダー 00 00 01 BA、MXF のパーティションパック、`FORM` でオフセット 8 が `AIFF` か `AIFC`、`caff`、`.snd`、`RF64` と `BW64` である。Wave64 は、仕様を読めなかったため、名前を示して拒否する。

probe は `format_name` に `avi`、`flv`、`ogg`、`mpeg`、`mxf`、`aiff`、`caf`、`au` のいずれかを出す。RF64 と BW64 は、サイズの示し方だけが違う WAV ファイルなので、`wav` として扱う。decode が復号するものはその中に無い。

## 4. 時刻

1. **AVI** は時刻を示さない。1パケットの長さはそのストリームの1単位で、n 番目のパケットは n 番目の時刻に当たる。中身のないパケットは、その前の画像を繰り返す。つまり、前の画像を長く表示する
2. **AVI の中の H.264** にはスタートコードがあり、パケットは復号する順に並ぶ。画像は H.264 §8.2.1 の順に、パケットが持つ時刻の1つずつに表示する。`pic_order_cnt_type` が 1 なら unsupported_format とする。ムービーの中では、各 NAL ユニットの前にその長さを置く。ストリームがオープン GOP の途中から始まる場合、ムービーは、正しく復号できる最初の画像から始まる
3. **AVI の中の MPEG-4 Visual** も同じように並べる。画像は、その後に続く B ピクチャより後に表示する。ストリームの形式にレイヤーのヘッダーが無ければ、最初の画像から取り出す。そこにも無ければ corrupt_file / invalid_bitstream とする。1パケットに複数の画像があれば unsupported_format とする。画像どうしが依存するほかのコーデックでは、順序が不明であることを `left_out` に示す
4. **AVI の中の MPEG 音声と AC-3** は、フレームに分け、隙間なくつなぐ。パケットの先頭は、フレームの先頭でなくてもよい
5. **FLV** はミリ秒単位の整数で示す。音声は、時刻と矛盾しない間は、隙間なくつなぐ（matroska-spec.md §4）。そのため、1フレームの長さはそのサンプル数と正確に一致する。MP3 のフレームがいくつか入ったタグは、フレームごとに1サンプルとする
6. **Ogg** は、ページの後ろまでのサンプル数を示す。リンクがいくつか続くファイルは、**同じトラックの上で**順に再生する。ストリームの数か形式がリンクによって違えば unsupported_format とする。別々のトラックにすると、プレーヤーはそのうちの1本しか再生しないからである
7. **MPEG-PS** の時計は 0 から始まるとは限らない。トランスポートストリームと同じく（mpegts-spec.md §4）、ムービーは最初に再生するものから始まる
8. **MXF** は、順序をインデックスで、レートをトラックごとに示す。インデックスが無い場合と、B ピクチャがあると示しながら順序を示さない場合（ffmpeg が書くファイルがこれに当たる）、H.264 の順序はストリームから求める。HEVC と MPEG-2 は unsupported_format とする
9. **AIFF、AIFF-C、CAF、AU、RF64、BW64** のトラックは1本で、0 から始まる

トラックには、各サンプルの前にデコーダが必要とする量を示す。AAC は1フレーム、Opus は 80 ミリ秒である（RFC 7845 §4.6）。H.264 以外の画像を持つ FLV は、画像の大きさをメタデータに示していなければならない。

## 5. ムービーの中の MP3

1. 符号化は audio-decode-spec.md §6 のものである。1サンプルは、レイヤーIII のちょうど1フレームである。それ以外は corrupt_file / invalid_bitstream とする。サンプリング周波数とチャンネル数は、途中で変わってはならない
2. 何を再生するかは、編集リストだけで決まる。トラックの中の info タグに意味はない
3. フレームのデータは、そのフレームより最大 511 バイト前から始まりうる。32 kHz 未満では 255 バイトである。数えるのはメインデータだけで、各フレームのヘッダー、チェックサム、サイド情報は含まない（`mp3::reach`）。聞こえる最初のフレームの前では、**このバイト数を持つだけのフレームに、さらに2つを加えて復号する**。その2つの周波数成分とサンプルが、次のフレームに重なるからである
4. cut も、切り出した部分の前に同じフレームを残す。cut の仕様の v0.5 までは、フレーム全体のバイト数で数え、加えるのは1つだけだった。そのため、フレームが小さいと、切り出した部分の最初の 23 ミリ秒が元と違う音になっていた
5. 聞こえる最初のフレームのすぐ前のフレームも、データが欠けていれば `decode.silent_frames` に数える。その場合、聞こえる最初のサンプルは正しくない

## 6. 圧縮していない音声

1. 8、16、24、32 ビットの整数、32、64 ビットの実数（それぞれ下位バイトが先のものと、上位バイトが先のもの）、G.711 の A-law と µ-law を読む。8 ビットのサンプルは、AVI、FLV、RF64、Matroska では符号なし、AIFF、CAF、AU とエントリ `sowt`、`twos`、`ipcm` では符号付きである
2. ファイルのパケットがどうであっても、1つの時点をムービーの1サンプルとする。大きさが同じサンプルは、テーブルの中でサンプルごとの領域を使わない
3. decode は、整数を FLAC と同じようにそのまま書く（audio-decode-spec.md §7.4）。A-law と µ-law は 16 ビットになる。実数は audio-decode-spec.md §7.2 により 16 ビットになる
4. 3チャンネル以上のとき、どのスピーカー用かは、これらのファイルには書かれていない。出力にも書かない
5. 12 ビットと 20 ビットなど、詰めて並べたサンプルは、名前を示して拒否する

## 7. 検証の方法

`tests/containers/run_tests.py` は、ffmpeg 9.1 でファイルを作り、次を比べる。

- decode のサンプルと、cut が切り出した部分のサンプルを、元のファイルか、ffmpeg の復号結果と比べる。整数と FLAC は完全一致、MP3 と実数は 16 ビットの1段以内とする
- MP4 と MKV へのコピーの画像を、順序と時刻も含めて元と比べる。後の画像を参照する画像があるH.264とないもの、オープン GOP、インターレース、MPEG-2、Motion JPEG を使う
- frame の画像3枚を、元の画像とその前後の画像と比べる
- ffmpeg が書かないファイルを `tests/containers/avi.py` で組み立てて使う。フレームの途中で終わるパケット、最初の画像の中にしかないデコーダの設定、オープン GOP の途中からの開始、悪意のある数値である

`tests/readers/run_tests.py` は、200 ファイルの全パケットを SHA-256 で ffprobe と比べ、壊した 2,400 ファイルを読む。

## 8. していないこと

- これらの形式の書き出し
- AVI の1パケットに入った複数の MPEG-4 画像（古い DivX と Xvid のファイルにある）と、大きさを示していない FLV の H.263、VP6、Screen Video
- Wave64、暗号化された FLV、データが別ファイルにある MXF、1トラックに複数の区間がある MXF
- Vorbis と Opus はコピーできるが、復号はできない。MPEG 音声のレイヤーI と II も復号できない
- カメラ、キャプチャーカード、レコーダーのファイルは手元になかった

## 9. 変更履歴

- v0.1（2027-01-02）: 最初のバージョン
