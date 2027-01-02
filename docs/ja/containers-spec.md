# OMVA AVI・FLV・Ogg・MPEG-PS・MXF・AIFF・CAF・AU とコンテナの無いストリームの仕様 v0.5 ドラフト

2027-01-02 作成。これらの形式のファイルを各部品がどう読み書きするかと、その多くに入っている2種類の音声、つまりムービーの中の MPEG 音声と、圧縮していない音声を、どう復号するかを定める。コンテナの無いストリーム、非圧縮の画像、H.261、Theora、ADPCM は §9 から §11 で扱う。エラーコードは OMVA エラー分類レジストリのものを使う。

状態: ドラフト。参照実装は `src/avi_file.rs`、`src/flv_file.rs`、`src/ogg_file.rs`、`src/mpeg_ps_file.rs`、`src/mxf_file.rs`、`src/pcm_files_file.rs`（AIFF、AIFF-C、CAF、AU、RF64、BW64）、`src/byte_stream.rs`（スタートコードのある画像）、`src/sound.rs`（復号）、`src/writers/` と `src/mux/container.rs`（書き出し）、`src/elementary/`（§9）、`src/plain_pictures.rs`、`src/theora_dirac_h261/h261/`、`src/theora_full/`（§10）、`src/adpcm_file.rs`（§11）である。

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
| IVF | https://wiki.multimedia.cx/index.php/Duck_IVF の説明。規格は存在しない |
| H.261 | ITU-T H.261 |
| WAV にある ADPCM の方式の番号 | RFC 2361 の appendix A |
| 非圧縮の画像 | Apple の [TN2162](https://developer.apple.com/library/archive/technotes/tn2162/_index.html) と QuickTime File Format、Microsoft の [BITMAPINFOHEADER](https://learn.microsoft.com/windows/win32/api/wingdi/ns-wingdi-bitmapinfoheader) と [8ビットの YUV 形式](https://learn.microsoft.com/windows/win32/medfound/recommended-8-bit-yuv-formats-for-video-rendering) |
| ADPCM | Microsoft の "New Multimedia Data Types and Data Techniques"、Apple の QuickTime File Format と Core Audio Format |
| Theora | 仕様書は開けなかった（この環境ではホストが遮断されている）。libtheora のファイルと、ffmpeg 9.1 の復号結果で確かめた |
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

## 5. ムービーの中の MPEG 音声

1. 符号化は audio-decode-spec.md §6 のものである。1サンプルはちょうど1フレームで、レイヤーはすべて同じである。それ以外は corrupt_file / invalid_bitstream とする。サンプリング周波数とチャンネル数は、途中で変わってはならない。レイヤーI と II は audio-decode-spec.md §6.5 に従い、3〜5 はレイヤーIII だけに当てはまる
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

`tests/written-containers/run_tests.py` は、16本のムービーを12の形式それぞれに書き出す。できた51ファイルを ffmpeg 9.1 で復号し、画像とサンプルが元と同じで、どのパケットも正しい時刻にあることを確かめる。バイト数は ffmpeg のファイルの 1.25 倍以内でなければならない。残りの141通りは、ファイルを残さずに断らなければならない。20種類のコーデック全部を含む23本のムービーから作った74ファイルも、同じ方法で1回比べ、全部一致した。

`tests/more-formats/run_tests.py` は §9 から §11 を確かめる。ファイルは ffmpeg 9.1 で作る。ストリームは前後でパケットが同じで、コピーは時刻も同じでなければならない。非圧縮の画像は1ビットも違わず、H.261 は規格が許す範囲で、Theora は完全に一致し、ADPCM のサンプルも完全に一致しなければならない。

`tests/readers/run_tests.py` は、200 ファイルの全パケットを SHA-256 で ffprobe と比べ、壊した 2,400 ファイルを読む。

## 8. これらの形式の書き出し

1. remux、cut、join、convert が書き出す。**出力の名前の末尾で形式が決まる。** 大文字と小文字は区別しない。

| 名前の末尾 | 形式 | コーデック |
|---|---|---|
| `.avi` | AVI（OpenDML の索引つき） | H.264、MPEG-4 Visual、MPEG-1、MPEG-2、Motion JPEG、VP8、VP9、AV1、PNG。AAC、AC-3、MPEG 音声のレイヤーII と III、PCM、A-law、µ-law |
| `.flv` | FLV | H.264、HEVC、AV1、VP9。AAC、MP3、AC-3、E-AC-3、FLAC、Opus。5,512・11,025・22,050・44,100 Hz で8ビットか16ビットの PCM |
| `.ogg`、`.oga`、`.opus` | Ogg | Opus、FLAC、Vorbis |
| `.mpg`、`.mpeg` | MPEG プログラムストリーム | MPEG-1、MPEG-2。AC-3、MPEG 音声のレイヤーII と III |
| `.ts`、`.m2t` | MPEG トランスポートストリーム | H.264、HEVC、MPEG-1、MPEG-2。AAC、AC-3、MPEG 音声のレイヤーII と III |
| `.mxf` | MXF の OP1a | H.264 か HEVC の1トラックと PCM の1トラック（同時に終わるもの）、またはどちらか一方 |
| `.aif`、`.aiff`、`.aifc`、`.caf`、`.au`、`.rf64`、`.bw64` | 名前のとおりの形式 | PCM。AIFF は整数だけ、CAF は8ビット以外 |

2. 出力は読み返して検証するため、**部品が読めるものだけを書く。** トラックごとに、種類とコーデック、サンプルの数、全バイトの SHA-256、キーフレーム、大きさまたはサンプリング周波数、全サンプルの時刻を比べる。H.264 と HEVC は単位ごとに比べる。スタートコードのある形式がキーフレームの前に繰り返す単位は除く。時刻の差は、形式の丸めの範囲だけ許す。FLV では1ミリ秒、MPEG のストリームでは 1/90,000 秒、Matroska から来た Vorbis では1ミリ秒である
3. **これらの形式には編集リストが無い。** そのため、復号はするが表示しない画像があるムービーは unsupported_format / unsupported_edit_list とする。キーフレーム以外から始めた部分の前に cut が残す画像がこれに当たる。速さを変えて再生する部分と、再生しないものが間に入った音声（join が AAC をつないだもの）も同じである。MP4、MOV、MKV なら全部表せる
4. 先頭より前と末尾より後の音声はファイルに残り、聞こえる。たとえば、AAC のエンコーダーが始めに必要とする 1,024 サンプルがある。`not_carried_over` に両方の長さを書く
5. 形式に置き場所が無いものも `not_carried_over` に書く。画像を回す向き、色、画素の形、言語、名前、チャプター、タイムコードのトラック、ムービーの外にあるボックスである。字幕は断る。字幕の無いムービーは別物だからである
6. **AVI** は、画像と音声のフレームを先頭から数える。そのため、各トラックの開始が最大で画像半分またはフレーム半分だけ前後することがあり、その場合は `not_carried_over` に書く。画像は最初の位置から始まる。この順番から H.264 の時刻を推測するプログラムでは、並べ替えの枚数だけ、音声が画像より先に出る。ffmpeg 9.1 がそうである。PCM は下位のバイトを先に置く
7. **FLV** の HEVC、AV1、VP9、AC-3、E-AC-3、FLAC、Opus には、Enhanced RTMP の番号を使う。古いプレーヤーはこれを知らない
8. **MPEG のストリームの時計**は0から始まり、最初のパケットの復号は 0.5 秒以降になる。ムービーが 26.5 時間より長くない限り、時計は一周しない
9. AIFF の8ビットのサンプルは符号つきにする。AIFF にはそれしか無いためで、音は変わらない
10. バイト数は ffmpeg 9.1 のファイルの 0.8 倍から 1.08 倍である。音声だけのトランスポートストリームは 1.15 倍から 1.23 倍になる。時計と表に専用のパケットを使うためである

## 9. コンテナの無いストリーム

1. ストリームだけのファイルがある。スタートコードのある H.264、H.265、H.266、MPEG-1、MPEG-2、OBU を並べた AV1、H.261 と、ac3-spec.md §3 の音声である。IVF と YUV4MPEG2 には、画像のための独自のヘッダーがある。どれもムービーとして読む。H.266 は `probe` で読めるが、書き出す部品はない。MP4 のファイルに必要なレコードを作らないためである
2. **時刻が示されていなければならない。** MPEG-1、MPEG-2、H.261、IVF、YUV4MPEG2 は示している。H.264、H.265、H.266、AV1 は、画像が等間隔だと約束している場合に限り示せる。示していないストリームは unsupported_format / missing_frame_rate とする。フレームレートを仮定することはしない。ffmpeg は毎秒25枚とみなすので、30枚の映像が、何も知らされないまま遅く再生される
3. エンコーダーは、時計だけを書いて約束を省くことが多い。ffmpeg から呼んだ x264 と x265 がそうである。この場合、エラーの `details.likely_rate` に、時計から計算した値を載せる。**`remux --input-rate <rate>` でフレームレートを指定する。** 整数、小数、分数のどれでもよい。時刻を示しているファイルに指定すると、invalid_argument / invalid_request とする
4. H.261 は、画像を 30000/1001 分の1秒の単位で数える。エンコーダーが省いた画像はこの番号に現れ、その前の画像が表示され続ける。大きさが2倍の静止画（Annex D）は断る
5. 書き出しは、出力の名前の末尾で決まる。

| 名前の末尾 | 書き出すもの |
|---|---|
| `.h264`、`.264`、`.avc` | スタートコードのある H.264。キーフレームの前に毎回パラメータセットを置く |
| `.h265`、`.265`、`.hevc` | 同じ方法の H.265 |
| `.m1v`、`.m2v` | MPEG-1、MPEG-2 |
| `.obu` | テンポラルデリミタのある AV1 |
| `.ivf` | 時刻のある AV1、VP8、VP9 |
| `.ac3`、`.eac3`、`.ec3`、`.aac`、`.adts`、`.mp3` | 音声のフレームを順に並べたもの |

6. **1トラックだけを書き出す。** 2本目があるムービーは断る。`--without` か `extract` で選ぶ。時刻を持てるのは IVF だけである。そのため画像は等間隔でなければならない。失われるものは `not_carried_over` に載せる。ストリームが示していないフレームレート、開始位置、色、§8-5 のほかの項目である
7. 出力は読み返し、§8-2 と同じ方法でムービーと比べる。区切りと詰め物の単位は中身が無いので、比較から除く。ストリームがフレームレートを示していない場合は、ムービーの値を使って読み返す
8. 1つのストリームの中で、画像の大きさ、フレームレート、標本の形式が変わってはならない。組にならない H.264 のフィールド、フィールドで符号化した H.265、VP8 の隠れた画像、VP9 の 4:4:0、1フレームに複数のブロックがある ADTS は unsupported_format とする。ADTS のチェックサムは計算しない

## 10. 非圧縮の画像、Hap、H.261、Theora

1. **非圧縮の画像** は、1サンプルが1枚の画像で、バイトの並びはサンプルエントリが示す。次のものを復号する
   - QuickTime: `2vuy`、`yuvs`、`yuv2`、`v210`、`v216`、`v308`、`v408`、`v410`、`r210`、`R10k`、`b16g`、`b48r`、`b64a`、`24BG`、`BGRA`、`RGBA`、`L555` と、16・24・32ビットの `raw `
   - Windows（AVI と、Matroska の `V_MS/VFW/FOURCC` か `V_UNCOMPRESSED`）: 15・24・32ビットの RGB、`I420`、`IYUV`、`YV12`、`NV12`、`P010`、`Y42B`、`Y800`、`GREY` と、上のコード
   - YUV4MPEG2: 4:2:0、4:2:2、4:4:4、不透明度つき、色なし。16ビットまで
2. サンプルのバイト数は、画像に必要な数とちょうど一致しなければならない。`v210`、`r210`、`R10k` の行は、Apple のソフトが書くように長くてもよい。0 でなければならないビットが 0 でない場合は corrupt_file / invalid_bitstream とする
3. Windows の RGB は、高さが負でない限り、最後の行から始まる。32ビットの4番目のバイトには意味が無いので、無視する。`v408` の不透明度は、TN2162 に従って 16 から 235 までとする。`r210` と `R10k` はフルレンジとして扱う
4. 色の表がある形式、実数の Hap、不透明度だけの Hap、4:1:1 は、名前を示して断る
5. **Hap** は MOV、AVI、Matroska から復号する。**H.261** の画素の形は 12:11 である。**Theora** は Ogg と Matroska から復号する。大きさは表示する部分の大きさとし、画像の数は、ファイルにある位置の情報と一致しなければならない
6. frame、black、faults、convert がこの全部を使える。コピーできるのは、コーデックに名前がある形式へだけである。非圧縮の画像と Hap は MOV、Matroska、AVI へ、H.261 は MOV と MP4 の間で、Theora は Matroska へコピーできる。AVI では `2vuy` の名前が `UYVY` になり、RGB は書けない。convert は、`2vuy`、`v210`、`v308`、`v408`、`v410`、`r210`、`R10k`、`raw `、Hap への変換ができる（convert-spec.md §5.9）

## 11. ADPCM

1. 復号するのは、Microsoft の方式（WAV、AVI、MOV、Matroska）、IMA の方式（Windows のブロックと、MOV と CAF の `ima4` である QuickTime のパケット）、Yamaha と Oki の方式である。結果は16ビットで、誤差は無い。計算方法を、形式そのものが整数で定めているためである
2. **サンプルの数は、ファイルに書かれた値に従う。** 最後のブロックには詰め物があり、どこまでが音かは、WAV の `fact` チャンク、CAF の `pakt` チャンク、MOV の表が示す。ffmpeg 9.1 は、WAV と MOV の詰め物も再生する。ブロックに入りきらない数が書かれていれば corrupt_file / invalid_header とする
3. 1ブロックをムービーの1サンプルとする。MKV と AVI は複数のブロックを1つのパケットに入れるが、それも分ける。デコーダは、MOV の1サンプルを1ブロックとして扱うためである。Yamaha と Oki には、先頭に状態を持つブロックが無い。1,024 フレームごとに区切り、先頭から順に復号する。そのため、途中から始まる部分は作れない
4. AVI では、フォーマットに書かれたサンプルレートから時刻を決める。ヘッダーには、速度が1秒あたりの整数のバイト数で書かれている。2 % を超えて食い違うときは、`left_out` で伝える。ffmpeg 9.1 は、Yamaha の方式に3分の1の速度を書く
5. ADPCM の WAV ファイルは、PCM の WAV と違い、ムービーとして読む。loudness と silence は、先に復号したファイルを求める
6. Windows の ADPCM は MP4、MOV、Matroska、AVI へコピーできる。`ima4` は MOV と MP4 の間だけである。エントリは QuickTime のパケット用のもの（バージョン1、圧縮ID −2、1パケットのサンプル数、ボックス `wave`）にし、ファイルも QuickTime のものとする。Apple のソフトウェアは、バージョン0のエントリにあるこの種の音声を受け付けない。WAV と CAF には書き出さない。convert は、Oki 以外の方式への変換ができる（convert-spec.md §4.7）

## 12. していないこと

- §8 に無い組み合わせの書き出し。MPEG のストリームの PCM・E-AC-3・Opus・DTS、Ogg の画像、MXF の複数トラック、音声だけの形式の A-law と µ-law、編集リスト無しで AAC をつなぐこと
- AVI の1パケットに入った複数の MPEG-4 画像（古い DivX と Xvid のファイルにある）と、大きさを示していない FLV の H.263、VP6、Screen Video
- H.261、Theora、Oki の ADPCM への変換と、コンテナの無い H.266 の書き出し
- Theora の公式のテストファイルと、カメラが記録した非圧縮画像のファイルでの確認
- Wave64、暗号化された FLV、データが別ファイルにある MXF、1トラックに複数の区間がある MXF
- Vorbis と Opus はコピーできるが、復号はできない
- カメラ、キャプチャーカード、レコーダーのファイルは手元になかった

## 13. 変更履歴

- v0.5（2027-01-02）: AVI に FFV1、非圧縮の画像、Hap、ADPCM を書ける（§10、§11）。convert は、これらへの変換ができる
- v0.4（2027-01-02）: コンテナの無いストリーム（§9）、非圧縮の画像・Hap・H.261・Theora（§10）、ADPCM（§11）
- v0.3（2027-01-02）: MPEG 音声のレイヤーI と II を復号する（§5）
- v0.2（2027-01-02）: これらの形式を書き出す（§8）
- v0.1（2027-01-02）: 最初のバージョン
