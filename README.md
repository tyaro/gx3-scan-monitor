# GX3シミュレータとSCAN-MONITOR

Windowsデスクトップ版のSCAN-MONITORで、GX Works3のGX3プロジェクトをPC上で試走し、回路やデバイス値を確認できます。実PLCは不要です。

## 起動する

1. [GitHub Releases](https://github.com/tyaro/gx3-scan-monitor/releases/latest) から **SCAN-MONITOR-Windows-x64.zip** をダウンロードし、ZIP全体を展開します。
2. 展開先の `SCAN-monitor.exe` を起動します。初回は単局試走のウィンドウが開きます。`gx3sim.exe`、DLL、`ui` フォルダーは同じ場所に置きます。

Windows x64とMicrosoft Edge WebView2 Runtimeを使います。アプリの起動にRust、Node.js、Pythonは不要です。WebView2 Runtimeが入っていない場合は、MicrosoftのEvergreen Runtimeを導入してください。[WebView2 Runtimeの入手先](https://developer.microsoft.com/microsoft-edge/webview2/#download-section)

## GX3を開く

1. **プロジェクト → 原本を開く** で、**標準 GX3** に対象ファイルを指定します。補助ツリーが必要なプロジェクトでは、同じプロジェクトの圧縮保存ファイルも **対応する圧縮 GX3（任意）** に指定します。圧縮保存ファイルは、GX Works3 で標準 GX3 の写しを開き、プロジェクトのプロパティのファイルサイズを「圧縮」にして保存すると作れます。その写しは全変換し直さず、標準 GX3 と同じ変換結果のものを組にしてください。
2. スキャン周期と初期化方式を選びます。監視点をまとめて登録する場合は **監視・手動入力（任意）** を開きます。
   - **ゼロ初期化**（`--initial zero`、既定）は、定数でないラベルを、宣言に初期値があっても 0 から始めます。
   - 名前に **＋ラベル** の付く方式（`dm+labels`・`latch+labels`）は、宣言した初期値から始めます。GX Works3のCPUシミュレータと比べたのは、STで使う1つの値のラベルです（プログラムの `INT`・`REAL`・`LREAL`、FBの中の `INT`・`REAL`）。`LREAL` は、試走が止まる文を外した中間データを `dm+labels` で流して比べました。元のGX3全体と `latch+labels` では比べていません。ラダーで使うラベルの初期値は比べていません。配列のラベルの初期値は未対応で、0から始まります。
3. **この原本を開く** を押します。プロジェクトツリーで開いたシートは中央上部のタブに並びます。

手元にGX3がない場合は、ZIPに入っている [`samples/contact-coil.gx3`](samples/contact-coil.gx3) を開きます。補助ツリーは不要です。**ウォッチリスト** に `M0` と `M1` を登録すると、1回送りの結果を確認できます。

構造体の配列のラベルを使う回路の見本として [`samples/structure-array-members.gx3`](samples/structure-array-members.gx3)（GX Works3 で作成、R08EN）も入っています。構造体の配列 `STORE` のメンバーに、添字が定数（`STORE[1].ID`）と index レジスタ（`STORE[Z0].ID`）の両方で書き込みます。`STORE[1].ID` は `D100` にも写します。**ウォッチリスト** にはラベル名を `STORE[1].ID` のように添字（定数）付きで登録できます。

構造体メンバーの配列の見本として [`samples/struct-member-arrays.gx3`](samples/struct-member-arrays.gx3)（GX Works3 で作成、R08EN）も入っています。上の見本の構造体に INT の配列のメンバー `ARR`（0..3）を足し、`STORE[1].ARR[2]` に定数の添字で、`STORE[Z0].ARR[1]` と `STORE[0].ARR[Z1]` にそれぞれ一方を index レジスタにして書き込みます。`STORE[1].ARR[2]` は `D110` にも写します。ラベル名は `STORE[1].ARR[2]` のように、どちらの添字も定数で指定します。

ST の見本として [`samples/st-data-access.gx3`](samples/st-data-access.gx3)（GX Works3 で作成、R08EN）も入っています。次の書き方を 1 つのブロックずつにまとめ、結果が GX Works3 の CPU シミュレータの値と一致することを [`tools/check_st_data_access.mjs`](tools/check_st_data_access.mjs) で確かめています。

- 定数のグローバルラベル（どの初期化方式でも、宣言した値で始まります）
- W・ZR・D・R・M などに割り付けた配列ラベル（多次元は最後の添字が先に進む順で並びます。デバイスと同じ値を共有します）
- `ITEMS[i].ID`・`ITEMS[i].SLOT[j]`・`ITEMS[i].ID.3` の読み書き（添字は定数・ラベル・計算式）
- WORD と DWORD（符号なし）の四則・`MOD`・比較・`AND`・`OR`・`XOR`・`NOT`、配列の要素とワードデバイスのビット（`Arr[2].0`・`D104.F`）
- `BMOV`・`FMOV`（デバイスと配列の要素）

標準GX3で構造体のメンバーごとに割り付けたデバイスも、中の構造体・配列のメンバーを含めて、デバイスと同じ値を共有します（[`tools/check_iec_struct_addresses.mjs`](tools/check_iec_struct_addresses.mjs) で、GX Works3のCPUシミュレータで読んだ値と比べています）。`BOOL` のラベルとメンバーは、ワードのビット（`D10.5`）への割付も読み、2つのメンバーを同じ番地に割り付けた形も読みます（[`tools/check_label_word_bits.mjs`](tools/check_label_word_bits.mjs) で、IEC XMLの試走とあわせて、CPUシミュレータの値と比べています）。構造体の配列に、先頭の番地と間隔で割り付けた形も、要素ごとにつなげます（[`tools/check_struct_array_addresses.mjs`](tools/check_struct_array_addresses.mjs) で、同じくCPUシミュレータの値と比べています）。2次元以上の構造体の配列など、つなげられない割付は、その構造体を使う回路があれば止めます。

[`samples/st-dword.gx3`](samples/st-dword.gx3)（同じく R08EN）は、DWORD の演算の見本です。ラベル・配列の要素・構造体のメンバー・`DWORD#16#…` の定数・`D156:UD` の演算と比較を、桁あふれと 0 を下回る引き算、型変換の結果を使う式、FB の入力に書いた式も含めて、[`tools/check_st_dword.mjs`](tools/check_st_dword.mjs) で GX Works3 の CPU シミュレータの値と比べています。

[`samples/st-function-struct.gx3`](samples/st-function-struct.gx3)（同じく R08EN）は、ST のファンクションの中で構造体と配列を使う見本です。ローカルラベルの構造体・構造体配列・配列の要素とメンバーの読み書き（`Items[Order[No + 1]].SLOT[Order[0]]` のような添字も含む）、構造体・構造体配列・配列を受ける入力、受けた値を別のファンクションへ渡す呼出し、`Copy := STORE[2];` のような構造体や配列をまるごと写す代入を、[`tools/check_st_function_struct.mjs`](tools/check_st_function_struct.mjs) で GX Works3 の CPU シミュレータの値と比べています。まだ何も書いていないローカルラベルを計算に使うと、値が決まらないので `function_local_unset` で止まります。ファンクションの検算では、書き込んだ要素とその値を実行順に出します。構造体・配列の全体の値は、変数の表には出しません。

[`samples/st-function-forms.gx3`](samples/st-function-forms.gx3)（同じく R08EN）は、ST のファンクションの中でデバイスを読み書きする形と、出力引数のあるファンクションを式の中で呼ぶ形（`nR := FN_OUT(7, 2, nS, nT) + nS;`・`FN_OUT(nA := 7, nB := 2, nDiff => nS)`）の見本です。呼び出したファンクションが、同じ式で読むデバイスやラベルを変えるときは、GX Works3 が変換した順に計算します。`D100 + FN_BUMP(1)` の `D100` は呼出しの後、`(D100 + 1) + FN_BUMP(1)` の `D100` は呼出しの前の値です。[`tools/check_st_function_forms.mjs`](tools/check_st_function_forms.mjs) で、82 件を GX Works3 の CPU シミュレータの値と比べています。桁指定のビットデバイス（`K4M120 := nSeed;`・`D127 := K2M124;`）、`INT` の符号の反転（`-FN_BUMP(1)`）、GX Works3 が警告を出して `INT_TO_DINT` を補う `D120:D + D128` も、この見本で確かめています。`nR := -nMin;` のように、`INT` の符号の反転をそのまま代入する形も読みます。-32768 の反転は、GX Works3 と同じく -32768 のままです。`DINT`・`LREAL` の反転と、`REAL` の反転をそのまま代入する形は未対応です。ファンクションが書かなかった出力には、GX Works3 では前の呼出しの値が残りますが、試走では値が決まらないものとして扱い、その値を使う所で止まります（文字列の出力は、呼出しの所で止まります）。

[`samples/st-operation-order.gx3`](samples/st-operation-order.gx3)（同じく R08EN）は、書いた順と違う順に変換される条件式の見本です。`NOT b AND 配列[i] <> 0` や `a < b OR (a = b AND c < d)`、`AND`・`OR`・`XOR` で 3 つ以上つないだ式（GX Works3 が、かっこをまたいで組み直します）のほか、比較と四則の中の `WORD_TO_INT`・`INT_TO_WORD` を、[`tools/check_st_operation_order.mjs`](tools/check_st_operation_order.mjs) で同じように確かめています。`NOT (a OR b)`・`NOT (a AND b)` は、GX Works3 が書いた通りに保存することも、`NOT a AND NOT b` のように開いて保存することもあり、どちらも読めます。

GX Works3 の変換の設定「ステップ数を最適化する」が「いいえ」の GX3 と、「最適化レベル」が 2 の GX3 も読めます。見本は、上の見本などの写しを、設定だけ変えて全変換した [`samples/st-operation-order-level2.gx3`](samples/st-operation-order-level2.gx3)・[`samples/st-operation-order-none.gx3`](samples/st-operation-order-none.gx3)・[`samples/st-fb-index-level2.gx3`](samples/st-fb-index-level2.gx3)・[`samples/iec-tank-pump-none.gx3`](samples/iec-tank-pump-none.gx3) です。[`tools/check_compile_options.mjs`](tools/check_compile_options.mjs) は、`st-operation-order` の 2 本を GX Works3 の CPU シミュレータの値と、残りの 2 本を元の見本の値と比べます。最適化しない GX3 には、変換結果の行がどの本文のものかが保存されません。本文の回路の番号から求め、1 つに決められない行があるプログラム（FBD の一部で起こりえます）は、理由を示して止めます。

[`samples/ld-search.gx3`](samples/ld-search.gx3)（R04）は、ラダーの `MAX`・`MIN`・`SQRT`・`BKCMP>=P_U` の見本です。[`tools/check_ld_search.mjs`](tools/check_ld_search.mjs) で、GX Works3 の CPU シミュレータの値と比べています。

ラダーの `CALL` は、引数 0〜5 個に対応しています。`@D210` のような、インデックスレジスタの無い間接指定も読み書きできます。引数 2 個の [`samples/ld-call-two.gx3`](samples/ld-call-two.gx3) と 5 個の [`samples/ld-call-five.gx3`](samples/ld-call-five.gx3)（R08EN）を、[`tools/check_ld_call_arguments.mjs`](tools/check_ld_call_arguments.mjs) で、GX Works3 の CPU シミュレータの値と比べています。引数 1・3・4 個は、R08P の [`samples/ld-call-counts.gx3`](samples/ld-call-counts.gx3)（下で説明）で比べています。この 2 本では、`DATEWR`・`DATEWRP` で書いた時刻を同じスキャンの `DATERD` で読むことと、`ADRSET` の番地を `@` で読むことも比べています。`ADRSET` が書く番地の数値は再現しません。

ラダーの基本的な命令の見本 [`samples/ld-basics.gx3`](samples/ld-basics.gx3)（R08EN）は、比較の接点（16・32ビットの符号あり・なしと、単精度）、接点の立上り・立下り、`FF`・`PLS`・`PLF`・`INV`、カウンタとタイマ、`MC`・`CJ`・`FOR`・`CALL`、`DVAL`・`STRINS`・`SCL` などを動かします。[`tools/check_ld_basics.mjs`](tools/check_ld_basics.mjs) で、24スキャンの記録と最後の値を、GX Works3 の CPU シミュレータの値と比べています。タイマは、時間が来て接点が入ることだけを比べ、時間の精度は比べていません。

ラダーと FBD の `FOR`〜`NEXT` は、16 重まで入れ子にできます。`BREAK`（ラダーだけ）は、いちばん内側の `FOR` だけを終えます。16 重を超えると `for_depth` で止まり、GX Works3 の CPU シミュレータ（R08EN）も、17 重目の `FOR` をエラー 3361H で止めます。見本 [`samples/nested-for.gx3`](samples/nested-for.gx3)（ラダーの CSV は [`samples/nested-for/program.csv`](samples/nested-for/program.csv)）を [`tools/check_nested_for.mjs`](tools/check_nested_for.mjs) で試走し、そのシミュレータで読んだ値と比べます（途中で変えた回数、0 と負の回数、1 重と 2 重の `BREAK`、16 重）。FBD の入れ子と、ラダーの実機の CPU の値は確かめていません。繰返しが次の上限を超えると、`loop_limit` で止まります。ラダーは、いちばん外側の `FOR` が始まってから終わるまでに実行した回路の数で、1,000 万です。FBD は、`NEXT` で `FOR` へ戻った回数で、1 つの回路の 1 回の実行につき合わせて 100 万です（回路の中に独立した繰返しがいくつかあれば、足し合わせます）。`FOR` の中の `CJ` などのジャンプは未対応です。

CPU パラメータの「プログラム共通のファイルを使用する」で設定したファイルレジスタの容量とファイル名は、GX3 から読んで試走に使います。`ZRRDB`・`ZRWRB` はこの容量で範囲を調べ、設定の無い GX3 と、そのほかの設定方式の GX3 では `file_register_configuration_unresolved` で止まります。見本 [`samples/ld-file-register.gx3`](samples/ld-file-register.gx3)（R08EN、64K ワード。ラダーの CSV は [`samples/ld-file-register/program.csv`](samples/ld-file-register/program.csv)）を [`tools/check_file_register.mjs`](tools/check_file_register.mjs) で試走し、GX Works3 の CPU シミュレータで読んだ値と比べます。同じ見本で、`BON`・`DBON`・`TCMP`・`CMLB`・引数 3 個の `ED-`・`DUTY`・`ZPUSH`・`ZPOP` と、`DUTY` 以外の立上りの形も比べています。試走は、設定の無い GX3 の `ZR` でも `MOV` などの読み書きを止めません（GX Works3 の CPU シミュレータは `ZR0` への `MOV` で止まりました）。

`R` と `ZR` は同じ記憶です。`R` は `RSET` で選んだブロック（32K 点）の `ZR` で、ブロック n の `R0` は `ZR(32768×n)` です。選んだブロックは次のスキャンにも残り、番号は `SD312` に出ます（`SD312` に書いてもブロックは替わりません。GX Works3 とは比べていません）。割込みは入ったときのブロックで始まり、終わると元のブロックに戻ります。設定した容量の外のブロックを選ぶと `file_register_block_range`（GX Works3 では 3405H）、インデックス修飾などでブロックの端か容量を超えると `device_out_of_range: 2820H` で止まります。見本 [`samples/ld-file-register-block.gx3`](samples/ld-file-register-block.gx3)（CSV は [`samples/ld-file-register-block/program.csv`](samples/ld-file-register-block/program.csv)）を [`tools/check_file_register_block.mjs`](tools/check_file_register_block.mjs) で試走し、GX Works3 の CPU シミュレータの値と、止まる 5 つの形を比べます。0.3.0 以前に保存した試走の状態で、同じ番号の `R` と `ZR` が別に入っているものは再開できません。読み込む初期値も、`R` と `ZR` の値が食い違うとき、範囲を超えるとき、`SD312` が 0 でないときは、試走を始めずに断ります。

別のプログラムの呼出しと、ユニットのバッファメモリの読み書きの見本 [`samples/ld-calls-units.gx3`](samples/ld-calls-units.gx3)・[`samples/ld-call-counts.gx3`](samples/ld-call-counts.gx3)（R08P）は、待機プログラムを呼ぶ `ECALL`・`ECALLP`、`TO`・`FROM` とその立上り・32ビットの形、引数が1・3・4個の `CALL`、`CALLP` を動かします。どちらも `--tree-from` に `samples/<見本名>/companion.gx3` を渡します。[`tools/check_ld_calls.mjs`](tools/check_ld_calls.mjs) で、GX Works3 の CPU シミュレータの値と比べています。バッファメモリは、書いた値を読み戻せることだけを比べ、ユニットが自分で書く値は比べていません。

割込みの許可と禁止の見本 [`samples/ld-interrupts.gx3`](samples/ld-interrupts.gx3)（R08EN）は、[`samples/iec-periodic.gx3`](samples/iec-periodic.gx3) にラダーを 1 本足したものです。ラダーの `EI` と `DI` で、50ms ごとの定周期のプログラムが動き始め、止まり、また動くことを確かめます。ワードを 0 にする `RST` と、接点が ON のままでも `EMOVP`・`E+P`・`E-P`・`DATEWRP` が 1 回だけ動くことも確かめます。`--tree-from` に `samples/ld-interrupts/companion.gx3` を渡します。[`tools/check_ld_interrupts.mjs`](tools/check_ld_interrupts.mjs) で、GX Works3 の CPU シミュレータの値と比べています。数える速さは比べていません。

PID 制御命令の見本 [`samples/ld-pid.gx3`](samples/ld-pid.gx3)（R08EN）は、`PIDINIT`・`PIDCONT`・`PIDSTOP`・`PIDRUN`・`PIDPRMW` とその `P` の形、不完全微分の `S.`・`SP.` の形を、6 ループずつ動かします。約 16 秒の間に、測定値の変更、停止と再開、手動と自動の切替え、設定値の変更を行い、入出力データを 10 回控えます。[`tools/check_ld_pid.mjs`](tools/check_ld_pid.mjs) で、GX Works3 の CPU シミュレータの値と比べています。単独の `PID` 命令 8 本の出力も比べます。

ST から呼ぶ `PID`・`PIDINIT`・`PIDCONT`・`S_PIDINIT`・`S_PIDCONT` の見本は [`samples/st-pid.gx3`](samples/st-pid.gx3)（R08EN）です。約 20 秒の間に、手動と自動のくり返し、入出力領域の交換、`S_PIDINIT` のやり直しを行い、1 秒ごとに作業域と入出力領域を控えます。[`tools/check_st_pid.mjs`](tools/check_st_pid.mjs) で、作業域の内部の値まで GX Works3 の CPU シミュレータの値と比べています。次は比べていないか、決まりの一部を推定しています。

- 手動から自動に戻した後、偏差が大きい間は、微分の項が入りません。境目は偏差 16 と 21 の間にあることだけが分かっているので、試走は 20 を超える間としています。
- 単独の `PID` は、続きの計算に要る値を作業域（設定の先頭から 7〜19 ワード目）に持ちます。実行を止めてから再び始めたときの動き、上下限と警報（動作の設定のビット 1・2・5）、周期の境目で測定値が変わるときの値は比べていません。
- 単独の `PID` か `PIDCONT` を使った試走の保存した状態は、v0.3.0 までの版との間では、どちらの向きにも開けません。

ST から呼ぶ `PIDSTOP`・`PIDRUN`・`PIDPRMW` と、その `S_` の形の見本は [`samples/st-pid-loops.gx3`](samples/st-pid-loops.gx3)（R08EN）です。4 ループずつを約 14 秒動かし、ループの番号を定数・計算・ファンクションの呼出しで書いて、停止・再開・設定値の変更を行います。`BMOV`・`FMOV` の値と点数に書いたファンクションの呼出しも確かめます。[`tools/check_st_pid_loops.mjs`](tools/check_st_pid_loops.mjs) で、GX Works3 の CPU シミュレータの値と比べています。これらの命令の引数に書いた計算は、`EN` が OFF の間も行います。
- ST の設定と作業域に、添字が変数の要素は渡せません。

1 回路に 1 命令ずつ置いた見本が 14 本あります。入力を入れて接点を ON にし、1 スキャン後の値を [`tools/check_ld_circuits.mjs`](tools/check_ld_circuits.mjs) で、GX Works3 の CPU シミュレータの値と比べています。R08P の 12 本は、`--tree-from` に `samples/<見本名>/companion.gx3` を渡します。

| 見本 | CPU | 命令 |
| --- | --- | --- |
| [`ld-shift.gx3`](samples/ld-shift.gx3) | R08EN | ビット・ワード・デバイス単位のシフト、`SMOV`・`CRC`・`CCD`・`SERMM`・`TZCP`・`HOURM` など |
| [`ld-compare.gx3`](samples/ld-compare.gx3) | R08EN | 結果を 3 点のビットに出す `CMP`・`ZCP`（16・32ビット、単精度、倍精度） |
| [`ld-bits-math.gx3`](samples/ld-bits-math.gx3) | R08P | グレイコード、ブロックの論理演算、上下限・不感帯、平均、単精度の三角関数・指数・対数など |
| [`ld-block-compare.gx3`](samples/ld-block-compare.gx3) | R08P | ブロックの比較 `BKCMP`、倍精度から整数への変換、データの分離、最大・最小、倍精度の三角関数・指数・対数など |
| [`ld-strings.gx3`](samples/ld-strings.gx3) | R08P | 文字列の比較・変換・結合・切出し・検索・挿入・削除 |
| [`ld-arithmetic.gx3`](samples/ld-arithmetic.gx3) | R08P | 符号なしの四則演算、ブロックの加減算、数値の型の変換、`LIMIT`・`SCL` |
| [`ld-tables.gx3`](samples/ld-tables.gx3) | R08P | BCD の三角関数・平方根、べき乗、単精度・倍精度の最大・最小、日時と秒の変換、データテーブル（`FIFW`・`FINS` など）、並べ替え |
| [`ld-bcd-double.gx3`](samples/ld-bcd-double.gx3) | R08P | BCD の四則演算、`BKBCD`・`DIS`・`UNI`、整数の型の変換、倍精度の四則演算、逆三角関数 |
| [`ld-convert.gx3`](samples/ld-convert.gx3) | R08P | 型の変換、文字列から数値への変換、`SEG`・`NDIS`・`NUNI`、長いブロック転送、時刻の加減算 |
| [`ld-dates.gx3`](samples/ld-dates.gx3) | R08P | 日付・時刻の比較、ミリ秒を含む時刻の加減算、`RAMPQ`・`TIMCHK` |
| [`ld-rotate.gx3`](samples/ld-rotate.gx3) | R08P | ビットの回転、`SUM`・`WSUM`・`MEAN`・`LIMIT`、単精度の乗除算 |
| [`ld-wide-strings.gx3`](samples/ld-wide-strings.gx3) | R08P | Unicode 文字列の転送と、シフト JIS との変換など |
| [`ld-transfer-math.gx3`](samples/ld-transfer-math.gx3) | R08P | 整数の四則演算、`MOV`・`BMOV`・`FMOV`、型の変換、論理演算、`BSET`・`BRST`・`TEST`・`DECO` など |
| [`ld-real-math.gx3`](samples/ld-real-math.gx3) | R08P | 単精度の四則演算と転送、整数から実数への変換、`LIMIT`・`MEAN`・`WSUM`・`DSUM` |

乱数・時計・タイマなど、実行のたびや読む時点で値が変わる回路は、比べる範囲から除いています。

`ld-transfer-math.gx3` の値は、GX Works3 で、接点をスキャンの終わりに OFF にする回路を足した写しを、1 スキャンだけ動かして取りました。`ld-real-math.gx3` の値は、接点を ON にしたまま読んだもので、`D` だけを比べています。スキャンの回数で値が変わる命令は入っていません。`EMOVP`・`E+P`・`E-P` は、この見本では何度動いても同じ値になります。1 回だけ動くことは、`ld-interrupts.gx3` で確かめています。

`ld-shift.gx3`・`ld-compare.gx3`・`st-exit.gx3`・`st-exit-after-block.gx3`・`st-return.gx3`・`st-call-order.gx3`・`st-value-forms.gx3`・`st-timer-devices.gx3`・`st-call-values.gx3` は、GX Works3 で保存した後に、変換の記録（`ConvertData/Progress.txt`）にあった保存先のパスだけを書き換えています。

プロセス制御命令の見本 [`samples/ld-process.gx3`](samples/ld-process.gx3)・[`samples/ld-process2.gx3`](samples/ld-process2.gx3)（R08P）は、`S.IN`・`S.PHPL`・`S.2PID`・`S.AT1`・`S.LLAG` など 15 種を動かします。[`tools/check_ld_process.mjs`](tools/check_ld_process.mjs) で、出力と作業域を、GX Works3 の CPU シミュレータの値と単精度の末尾の桁まで比べています。比べたのは、この見本の設定の範囲です。`S.PID` の周期、`S.PHPL2`、`S.AT1` の時間切れ以外の警報は比べていません。

ST の汎用 FUN・汎用 FB の見本 [`samples/st-library-calls.gx3`](samples/st-library-calls.gx3)（R08EN）は、数値・時間・型変換・文字列の関数（`SIN_E` のような EN・ENO 付きの形を含む。EN は TRUE だけ）と、`SR`・`RS`・`R_TRIG`・`F_TRIG`・`CTU`・`CTD`・`CTUD`・`COUNTER_FB_M`・`TP`・`TON`・`TOF`・`TIMER_10_FB_M`・`TIMER_100_FB_M` を呼びます（時間を計るものは、完了した後だけを比べます）。結果は、デバイスを割り付けた配列（`LREAL`・`STRING` を含む）に入ります。[`tools/check_st_library_calls.mjs`](tools/check_st_library_calls.mjs) で、GX Works3 の CPU シミュレータの値と比べています。`STRING_TO_INT`・`STRING_TO_DINT` は、GX Works3 と同じく文字の位置で読みます。1 文字目が符号、続く 5 文字（`DINT` は 10 文字）が数字で、空白と終わりの後は 0 です（`'12'` は 20000）。変数に前の長い文字が残っていれば、それも読みます。残っている文字が分からないとき（ファンクションのローカル変数や関数の結果が短いとき、`STRING[2]` のような短い変数で宣言の外まで読むとき、FB の引数で写した配列で写しの元と先の残りが違うとき）は、値を作らずに止めます。前の版で `--export-ir` した IR は宣言の長さを持たないので、必要な桁が文字列の終わりより後ろに及ぶと止まります（デバイスを割り付けた変数は除く）。GX3 から書き出し直してください。END の照合値（digest）は終わりまでの文字列だけを比べるので、残っている文字の違いは現れません（保存した状態には入っていて、再開後も同じ値になります）。`WSTRING` の変数には対応していません。

タイマの FB の途中の値は、見本 [`samples/st-timer-fb.gx3`](samples/st-timer-fb.gx3)（R08EN。取込み用の XML は [`samples/st-timer-fb/build.mjs`](samples/st-timer-fb/build.mjs)）を [`tools/check_st_timer_fb.mjs`](tools/check_st_timer_fb.mjs) で試走して、GX Works3 の CPU シミュレータの値と比べます。`TP`・`TON`・`TOF` と `TP_E`・`TON_E`・`TOF_E` は、計っている途中で入力が切れたとき、設定が変わったとき、`EN` が切れたときも、出力と経過時間（数 ms の幅の中）が合います。設定は計り始めたときの値を使い、`EN` が切れている間は出力を保ったまま時間だけが進みます。`TIMER_…_FB_M`（`TIMER_10`・`TIMER_100`・`TIMER_LOW`・`TIMER_HIGH`・`TIMER_CONT`・`TIMER_CONTH`）は、数も出力も同じです。数え方は、次の `OUT T` と同じです。前の版で保存した状態を開いたときの注意は、次の `OUT T` の説明にあります。

ラダーの `OUT T`・`OUTH T`・`OUT ST` と、ST の `OUT_T`（`TIMER`・`RETENTIVETIMER`）は、CPU 全体で共通の 10ms・100ms などの刻みで数えます。

- コイルが入っているスキャンごとに、前のスキャンから進んだ刻みを足します。入った最初のスキャンでも足すので、時間は設定より 1 刻みほど短くなることがあります。
- `CJ` などで `OUT T` を飛ばしたスキャンの刻みは失われます。
- 設定に達した後で設定値を変えても（上げても下げても）、コイルが切れるまで（積算のものはリセットするまで）、現在値は変わらず、接点も入ったままです。カウンタも、リセットするまで同じです。設定に達したカウンタの現在値をプログラムで書き換えると、現在値は書いた値になりますが、接点は入ったままで、リセットするまで次のパルスも数えません。設定に達する前に設定以上の値を書くと、接点はすぐには入らず、次のパルスで 1 つ数えたときに入ります（設定 5 に `5` を書くと、次のパルスで `6` になって入ります）。ラダーの見本 [`samples/ld-counter-writes.gx3`](samples/ld-counter-writes.gx3)（R08EN）を [`tools/check_ld_counter_writes.mjs`](tools/check_ld_counter_writes.mjs) で試走し、`MOV`・`FMOV` で `0`・設定より小さい値・設定と同じ値・大きい値を書く 11 個のカウンタの最初の 50 スキャンの値と、設定に達した後で `0`・`2`・`9` を書く 3 個のタイマの値を、GX Works3 の CPU シミュレータの値と比べています。負の数・32767・ロングカウンタへの書込み、途中のタイマへの書込み、`E+`・`E-`・`E*`・`DINT2FLT` のちょうど半分の丸めは、[`samples/ld-timer-counter-values.gx3`](samples/ld-timer-counter-values.gx3)（同じく R08EN）で同じように比べています。カウンタの現在値は符号なしの 16 ビットで数えます。32767 の次は 32768（読むと `-32768`）で、`-1` を書くと、次のパルスで `0` になって接点が入ります。ロングタイマ・ロングカウンタも、設定に達した後は、リセットするまで（積算でないロングタイマはコイルが切れるまで）設定を変えても同じです。GX Works3 と比べたのは、ST に書いた `OUT_T`・`OUT_C` です（積算のロングタイマは比べていません）。ロングカウンタの現在値への書込みは、カウンタと同じ動きで、ラダーと ST（ラベルの `.N`）で比べました。最大値 4294967295 の次のパルスは、GX Works3 での動きを確かめていないので止めます。
- タイマ（`T`）の現在値は、ラダーで書けます（`MOV K0 T30`）。設定に達した後に書くと、書いた値のまま、接点も入ったままです。途中で書くと、その値から進みます。途中で設定以上の値（`-1` も）を書くと、次の `OUT T` で設定と同じ値になって接点が入ります。コイルが OFF のタイマ（初期値を読み込んで始め、まだ `OUT T` を実行していないものも）に 0 以外を書く形は、GX Works3 での動きを確かめていないので止めます。積算タイマ（`ST`）・ロングタイマの現在値への書込みは未対応で、止めます。
- 同じタイマのコイルを 1 スキャンに 2 回実行すると、刻みも 2 回足すので、2 倍の速さで進みます（ロングタイマを除きます。GX Works3 と比べたのは ST の `OUT_T` だけです）。

前の版（v0.3.0 まで）で保存した状態を開くと、設定に達していたカウンタは、上の決まりのとおり達したままになります。保存したときに計っていたタイマ（ロングタイマを除く）は、前の版の数え方で数えた現在値から続きます。そのため、コイルが入ったスキャンの刻みの分（スキャンが長いと複数）だけ少ないことや、`CJ` で飛ばした間の刻みの分だけ多いことがあります。このずれは、コイルが切れるか現在値をリセットするまで残ります。積算のもの（`ST`・`TIMER_CONT`・`TIMER_CONTH` など）は、コイルが切れても、現在値をリセットするまで残ります。

見本 [`samples/timer-ticks.gx3`](samples/timer-ticks.gx3)（R08EN。ラダーの CSV は [`samples/timer-ticks/program.csv`](samples/timer-ticks/program.csv)）を [`tools/check_timer_ticks.mjs`](tools/check_timer_ticks.mjs) で試走し、GX Works3 の CPU シミュレータの 238 スキャンの値と同じ規則で動くことを確かめます。ラダーの `OUT ST` は、GX Works3 の値と比べていません（積算は ST の `RETENTIVETIMER` で確かめました）。`TIMER_…_FB_M` で、設定に達した後に設定値を上げる形も比べていません。ロングタイマ（`LT`・`LST`）は、コイルが入ったスキャンから計ります。

`SR`・`RS`・`R_TRIG`・`F_TRIG`・`CTU`・`CTD`・`CTUD` と、その `_E` の形、`COUNTER_FB_M` の毎スキャンの値は、見本 [`samples/st-fb-enable.gx3`](samples/st-fb-enable.gx3)（R08EN。取込み用の XML は [`samples/st-fb-enable/build.mjs`](samples/st-fb-enable/build.mjs)）を [`tools/check_st_fb_enable.mjs`](tools/check_st_fb_enable.mjs) で試走して、GX Works3 の CPU シミュレータの値と比べます。`_E` の形は、`EN` が切れている間は FB を呼ばず、入力も渡しません（GX Works3 の変換後のコードも同じ形です）。そのため、`EN` が切れている間に入力が ON になり、ON のまま `EN` が入ると、そのスキャンで立上りとして扱います（`F_TRIG_E` の立下りと、カウンタの計数も同じ）。プログラミングマニュアル（SH-081226）の `R_TRIG_E`・`F_TRIG_E` のタイミング図では、この場合にパルスが出ません。実機でどちらになるかは確かめていません。前の版（v0.3.0 まで）は `EN` が切れている間も前回の入力を更新していたので、その間に保存した状態を新しい版で再開すると、`EN` が入ったときの最初の立上り・立下り・計数が 1 回抜けたり、余分に 1 回出たりすることがあります。次の変化からは、立上り・立下りを正しく見つけます。ただし、カウンタの数はこの 1 回の分だけずれたままになり、設定値に届く時も変わります。ずれは、リセットかロードなどで数がそろうまで残ります。

[`samples/st-bool-members.gx3`](samples/st-bool-members.gx3)（R08EN）は、ビット指定で割り付けた構造体の中に `BOOL` だけの構造体とその配列がある形、汎用 FB の入力に式を書く形（`CTU(CU := A AND NOT B, PV := 1 + 1, …)` など）、`BCD_TO_STRING` の見本です。[`tools/check_st_bool_members.mjs`](tools/check_st_bool_members.mjs) で、GX Works3 の CPU シミュレータの値と比べています。FB の入力の式は、FB を呼ぶ前に全部計算します。`BCD_TO_STRING` は 4 桁の右づめで、前を空白で埋めます（32 ビットの `BCD_TO_STRING` の 8 桁は比べていません）。見本は、GX Works3 が残したデバイスメモリの値を外したものです。GX Works3 で開き直せるかは確かめていません。

[`samples/st-exp-ln.gx3`](samples/st-exp-ln.gx3)（R08EN）は、ST の `EXP`・`LN`（REAL）の見本です。[`tools/check_st_exp_ln.mjs`](tools/check_st_exp_ln.mjs) で、GX Works3 の CPU シミュレータの値と比べています。底は e です（プログラミングマニュアルは 2.71828 と書いていますが、シミュレータの値は e と合います）。

[`samples/st-for-range.gx3`](samples/st-for-range.gx3)（R08EN）は、`FOR` の範囲にラベルを書く見本です。始まりの値に書いた定数ラベル・変数・配列の要素（`List[Pos + 1]` のような添字も含む）・構造体のメンバー・デバイスと、`BY` に書いた定数ラベル・変数・配列の要素を、[`tools/check_st_for_range.mjs`](tools/check_st_for_range.mjs) で同じように確かめています。始まりの値は 1 回だけ読みます。`BY` の値は回るたびに読み、その符号で回る向きを決めます。`BY` に書いた計算式と、`BY` にラベルを書いた `FOR` の終わりの値に書いた関数の呼出しは読めず、読込みで止まります。

[`samples/st-for-limit.gx3`](samples/st-for-limit.gx3)（同じく R08EN）は、`FOR` の終わりの値に配列の要素・構造体のメンバー・デバイスを書く見本です。`List[Pos + 1]` や `List[List[1] + 1]` のような添字も含め、[`tools/check_st_for_limit.mjs`](tools/check_st_for_limit.mjs) で同じように確かめています。終わりの値は回るたびに読むので、本文がその要素や添字を変えると、次の回から効きます。`BOOL_TO_INT(Bits.0) + 2 * BOOL_TO_INT(Bits.1)` のように、ビットを数に直した値をそのまま計算に使う形も、この見本で確かめています。`BY` にラベルを書いた `FOR` の終わりの値に、計算した添字の要素（`List[Pos + 1]` など）を書いた形は確かめていません。

[`samples/st-control.gx3`](samples/st-control.gx3)（同じく R08EN）は、`REPEAT`・`WHILE`・`CASE` と、`BY` にデバイスを書いた `FOR`、負の整数の割り算の見本です。[`tools/check_st_control.mjs`](tools/check_st_control.mjs) で、GX Works3 の CPU シミュレータの値と比べています。`UNTIL` にビットを1つだけ書いた形は、[`samples/st-exit-after-block.gx3`](samples/st-exit-after-block.gx3) で比べています。`WHILE` にビットを1つだけ書いた形は比べていません。

[`samples/st-return.gx3`](samples/st-return.gx3)（同じく R08EN）は、`RETURN` の見本です。`RETURN` は、それを書いた POU（プログラム・FB・ファンクション）だけを終えます。`FOR` の中からでも同じです。[`tools/check_st_return.mjs`](tools/check_st_return.mjs) で、GX Works3 の CPU シミュレータの値と比べています。ラダー・FBD のインライン ST の `RETURN` と、同じブロックにシートが複数ある ST の `RETURN` は未対応で、止めます。

[`samples/st-call-order.gx3`](samples/st-call-order.gx3)（同じく R08EN）は、式の中のファンクションが、同じ式の読む値を書き換える 75 の形の見本です。`INT` の `ABS` と符号の反転を含む式もあります。[`tools/check_st_call_order.mjs`](tools/check_st_call_order.mjs) で、GX Works3 の CPU シミュレータの値（[`samples/st-call-order.json`](samples/st-call-order.json)）と比べています。値は、同じ本文と番地をほかの形と一緒に入れた別の GX3 で読んだものです。

[`samples/st-timer-devices.gx3`](samples/st-timer-devices.gx3)（同じく R08EN）は、ST の `OUT_T`・`OUT_C` にデバイスを書く形、1 スキャンに 2 回のコイル、実行しないコイル、ロングタイマの見本です。[`samples/st-value-forms.gx3`](samples/st-value-forms.gx3)（同じく R08EN）は、設定に達した後で設定を変える形のほか、符号の反転や、配列・構造体を FB に渡す形をまとめています。[`samples/st-call-values.gx3`](samples/st-call-values.gx3)（同じく R08EN）は、`ADD`・`MUL`・`ABS`、符号の反転、`RETURN`、ロングタイマ・ロングカウンタ、カウンタの現在値への代入、`STRING_TO_INT`・`STRING_TO_DINT`（止まる形の手前までの 23 形）の見本です。[`samples/st-counter-values.gx3`](samples/st-counter-values.gx3)（同じく R08EN）は、カウンタのラベルの現在値 `.N` への代入と `RST`、`COUNTER_FB_M` の初期値、`REAL`・`LREAL` の丸めの境目の見本です。[`samples/st-operand-forms.gx3`](samples/st-operand-forms.gx3)（同じく R08EN）は、`STRING_TO_INT` の結果をそのまま計算に使う形と、`ADD`・`MUL` の中のファンクションが同じ呼出しの読む値を書き換える形、途中で切った積算タイマの見本です。[`tools/check_st_timer_devices.mjs`](tools/check_st_timer_devices.mjs) で、この 5 つを GX Works3 の CPU シミュレータで動かして読んだ値と比べています。

GX3 の ST の符号の反転（`-nA`・`-(nA)`・`-nA * 2`）は、`INT`・`DINT`・`REAL`・`LREAL` に使えます。GX Works3 の CPU シミュレータと同じく、`INT`・`DINT` の最小値はそのまま、`REAL` の `0.0` は符号の無い `0.0` になります。

GX3 の ST の `ADD`・`MUL` は、`INT`・`DINT`・`REAL`・`LREAL` に使え、3 つ以上の値も渡せます（`ADD(D100, nA, 3)`。左から 1 つずつ計算します）。`INT`・`DINT` の範囲を超えた結果は、GX Works3 の CPU シミュレータと同じく下位の 16（32）ビットになります。`ADD_E`・`MUL_E` は `INT`・`DINT`・`REAL` に使え、`EN` が `FALSE` の間は代入先を書き換えません。使えるのは、結果をそのまま代入する形だけです。`LREAL` の `ADD_E`・`MUL_E` は未対応で、止めます。`ABS` は `INT`・`DINT`・`REAL`・`LREAL` に使えます（最小値の `ABS` は最小値のままです）。

`REAL` の和・差・積は、CPU シミュレータと同じく、ちょうど半分のときに 0 から遠い側へ丸めます（16777216 に 1 を足すと 16777218）。ラダーの `E+`・`E-`・`E*` も同じです。`LREAL` の定数は 15 桁に丸めます（丸めると `LREAL` の最大値を超える定数は止めます。GX Works3 での値は確かめていません）。`DINT_TO_REAL`・`LREAL_TO_REAL` に変数を渡したときのちょうど半分の値は、GX Works3 と比べていません。見本 [`samples/st-call-types.gx3`](samples/st-call-types.gx3)（R08EN）を [`tools/check_st_timer_devices.mjs`](tools/check_st_timer_devices.mjs) で試走し、`EN` を切り替えたときの毎スキャンの値と、丸めが値に出る数を、GX Works3 の CPU シミュレータの値と比べています。

[`samples/st-case-label.gx3`](samples/st-case-label.gx3)（同じく R08EN）は、`CASE` の値に定数ラベルを書く見本です。定数ラベル、数字との並び（`LAST_POS, 8:`）、範囲（`MINUS_ONE..0:`・`2..FIRST_POS:`）、範囲と 1 つの値の並び、選ぶ値に書いた計算式（`CASE Pos - 1 OF`）を、[`tools/check_st_case_label.mjs`](tools/check_st_case_label.mjs) で同じように確かめています。

[`samples/st-fb-index.gx3`](samples/st-fb-index.gx3)（同じく R08EN）は、FB と計算した添字の見本です。FB の本文の `配列[Pos + 1 + Cnt]`・`STORE[No + 1].COUNT`・`STORE[No].SLOT[3 - Cnt]` と、FB の呼出しの入力・出力・入出力（`VAR_IN_OUT`）の引数に書いた `配列[Base + 1]`・`STORE[Base + 1].ID`、文字列の配列の要素へ出す引数を、[`tools/check_st_index.mjs`](tools/check_st_index.mjs) で確かめています。出力と入出力の引数の計算した添字は、保存された回路のとおり、FB を呼ぶ前の値を使います。計算の無い添字（`配列[Base]`）は、FB の本文で変わると、書戻しの先も変わります。1 回の呼出しで、計算した添字の入出力引数とほかの入出力引数が同じ要素を指すと、GX Works3 の CPU シミュレータと値が合わないため、`fb_in_out_overlap` を出して止まります。計算の無い書き方どうし（ただのラベルや定数の添字）では止まらず、値が違うことがあります。

[`samples/macro-fb.gx3`](samples/macro-fb.gx3)（同じく R08EN）は、マクロ型のFBの引数の見本です。GX Works3はマクロ型のFBを呼出しごとに展開するので、変数を1つ書いた引数（デバイス、ラベル、添字が数字か定数ラベルの要素、構造体のメンバー、ワードのビット）は写さず、本文から直に読み書きします。書かない出力は実引数の値が残り、本文が引数と同じ変数を書き換えれば引数にも見えます。`Z` で修飾した引数は、本文が `Z` を書き換えると、指す先も変わります。式、添字が変数の要素、停電保持の出力（`VAR_OUTPUT RETAIN`）は、サブルーチン型と同じく呼出しの前後で写します。STからSTのFBを呼ぶ形を、もう1つの見本 [`samples/macro-fb-members.gx3`](samples/macro-fb-members.gx3) と合わせて、[`tools/check_macro_fb.mjs`](tools/check_macro_fb.mjs) でGX Works3のCPUシミュレータの値と確かめています。FBの種別は、GX Works3が変換で残した記録から読みます。写さない引数の値は、FBのインスタンスのメンバーには入りません。GX Works3と同じく、前に写した値か初期値のまま残るので、モニタでは引数に書いた変数の方を見てください。ラダーから呼んだとき、本文がSTのマクロ型のFBの数値の出力を、同じ型の変数かデバイス1つに結ぶと、本文がその変数に直に書き、インスタンスの値は変わりません（`INT` でGX Works3のCPUシミュレータと同じ。`WORD`・`DINT`・`REAL` は同じ動きとみなしています）。同じ呼出しのほかの出力がその変数に重なるときは、`fb_wired_output_overlap` を出して止まります。写す出力の先頭が重なるか、本文の後の出力（配列・文字列・添字付きのデバイス・端子につないだ回路の命令を含む）でその変数の値が変わったときです。次の形はGX Works3と比べていないため、マクロ型でも写します：LDからの呼出しの入力と、上に書いた以外の出力、FBDからの呼出し、`STRING`（1つの値）・構造体の配列のうち `STORE[1].SPOTS` のように要素の中にあるものの引数。構造体1つを渡す入力・出力・`VAR_IN_OUT` は、GX Works3と同じく直に読み書きします。STからの呼出しでは、配列全体の入力・出力・`VAR_IN_OUT` も直に読み書きします（構造体の配列も同じ）。`BOOL`・構造体の配列の `VAR_IN_OUT` と、`STRING` の配列の入力・出力は、両方の種別でGX Works3のCPUシミュレータと同じ値になります。本文が直に使う配列に、写す出力（停電保持の出力、添字が変数の要素に結んだ出力）が重なる呼出しでは、本文の後に写した値が残ります（`INT` の配列でGX Works3のCPUシミュレータと同じ。ほかの数値と `BOOL` の配列は同じ動きとみなしています）。写して戻す `VAR_IN_OUT` が本文の後にその配列を変える呼出しと、本文が直に使う構造体・`STRING` の配列を写す引数が変える呼出しは、GX Works3と比べていないため `fb_direct_argument_overlap` を出して止まります。STからは、本文がラダーのFBも、両方の種別で呼べます（本文がFBDのFBは未対応で、理由を出して止まります）。種別の記録が無い前の版のIRでは、`fb_type_unrecorded` を出して止まるので、GX3から出し直してください。[`samples/macro-fb-arrays.gx3`](samples/macro-fb-arrays.gx3) で、`INT` の配列と構造体を渡す両方の種別・本文がSTとラダーの両方を、同じスクリプトがGX Works3のCPUシミュレータの値と比べます。本文がラダーのマクロ型に渡す1つの値（直に読み書きする）と、`INT`・`BOOL` 以外の配列は、同じ動きとみなしています。`BOOL` の配列の入力・出力も、マクロ型では直に読み書きし、GX Works3のCPUシミュレータと同じ値になります（サブルーチン型は写し、これも同じ値になります）。

GX3のラダーでは、FBのインスタンスの1次元配列の要素を、`MOV Unit.Nums[2] D503` のように読めます（添字は宣言の範囲内の整数定数。数値の型と命令の型が合うもの）。`INT` の値がGX Works3のCPUシミュレータと同じになることを確かめています。`WORD`・`DINT`・`REAL` とFBDは比べていません。要素への書込み、`CALL` の引数に渡す形、添字が変数か `Z` の形、2次元以上の配列、構造体の配列は、今までどおり止めます。

[`samples/st-multi-dim.gx3`](samples/st-multi-dim.gx3)（同じく R08EN）は、多次元配列の見本です。`Grid[Row, Col]`・`Grid[Row + 1, Col - 1]`・`Cube[Row, Col, 0]`・`Grid[0, 0].4` の読み書きと、FB の引数、行をまたぐ `BMOV`・`FMOV` を、同じ `check_st_index.mjs` で確かめています。添字は次元ごとに範囲を確かめ、外れると止まります。FB の出力と入出力の引数では、変数の添字（`Grid[Row, Col]`）が呼出しの間に変わって別の要素を指すようになると、`fb_argument_moved` で止まります。計算した添字と、変数か要素の添字を一緒に書いた引数（`Grid[Row + 1, Col]`）は、読込みで止まります。**ウォッチリスト** には `Grid[1,2]` のように登録できます。LD・FBD の多次元配列、ファンクションの中の多次元配列、多次元配列の全体の代入、多次元配列のメンバーの監視、SLMP のラベル名での読み書きには未対応です。

試走中に ST の添字が配列の範囲を外れるなどして止まったときは、エラーの前に、止まった文の POU 名と行を付けます。FB の中なら `ST_STORE 1行目: FB_STORE 3行目: index_out_of_range: …` のように、呼んだ側、FB の順です。何行かに分けて書いた文は、最初の行を示します。

[`samples/st-long-index.gx3`](samples/st-long-index.gx3)（同じく R08EN、ZR は 64K 点）は、32 ビットの添字の見本です。ロングインデックスレジスタ（`LZ0`）とその修飾（`ZR16LZ0`・`ZR0LZ1:D`・`M20LZ0`）、DINT のラベルと計算の添字、32767 を超える添字（要素数 50000 の配列）、これらを使う `BMOV`・`FMOV` を、同じ `check_st_index.mjs` で確かめています。`LZ0` そのものも監視でき、32 ビットの符号付きの値を表示します（監視だけで、試走の入力や SLMP では書けません。連続番地を見る **デバイスモニタ** タブには出せません）。[`samples/far-index.gx3`](samples/far-index.gx3)（ZR は 384K 点）では、FB と `BMOV` の引数に書いた 32767 を超える定数の添字、要素数 70000 の配列、`ZR320016` や `ZR393215` のような大きな番地になる `LZ` 修飾、LD と FBD に書いた `LZ0` と `LZ` 修飾、同じ項や変換の呼出しを何度も含む `AND`・`OR`・`XOR` を、同じツールで確かめています。[`samples/st-nested-index.gx3`](samples/st-nested-index.gx3) は、配列の要素や構造体のメンバーを添字にした書き方（`Table[Order[Pos]]`・`Table[Order[Pos + 1]]`・`STORE[Order[Pos]].COUNT`）の見本です。代入・条件・`BMOV`・FB の引数で使えます。ただし、FB の出力と入出力（`VAR_IN_OUT`）の引数では、GX Works3 の CPU シミュレータが保存された命令の順と違う要素を使うことがあるため、次の 2 つは止まります。計算を含む入れ子（`Table[Order[Pos + 1]]`）は未対応として止まり、計算の無い入れ子（`Table[Order[Pos]]`）は、入出力なら FB の呼出しの間に、出力なら書き出した後に、FB の本文やほかの引数の書戻しで添字が変わって別の要素を指すと、`fb_argument_moved` を出して止まります。確かめるのは、入出力は呼出し前と書戻しの直前、入出力と出力は書戻しがすべて済んだ後です。FB の本文の途中だけ添字が変わって元に戻るときは止まらず、GX Works3 と値が違うことがあります。止まったときも、先に済んだ書戻しは元に戻りません。

CPU再起動では、ラッチ範囲のデバイス、ラッチリレー `L`、停電保持のラベルの値が残ります。時計も初めの日時に戻らず、続きから進みます（[PLCの時計](#plcの時計をplcの回路で合わせる)）。停電保持のラベルは、グローバル（`VAR_GLOBAL_RETAIN`）、プログラムと FB のローカル（`VAR_RETAIN`）、FB の出力（`VAR_OUTPUT_RETAIN`）と公開変数（`VAR_PUBLIC_RETAIN`）で、構造体・配列と、FB の中の FB のものを含みます。タイマ・カウンタのラベルは、現在値・接点・コイルの状態が残ります。タイマは残った現在値から続きを数え、カウンタは入力が ON のままなら数え直しません。GX Works3 の CPU シミュレータで STOP → RESET した後の値に合わせています。ラッチ範囲を設定していない（既定のままの）GX3 でも使えます。`VAR_OUTPUT_RETAIN` の出力を呼出しの引数に書けるのは、ST と LD から呼ぶ FB だけで、FBD の配線に使う呼出しは未対応です。

ST の `OUT_T`・`OUT_C` は、タイマ・カウンタのラベル、そのコイル（`tHold.C`）、デバイスのコイル（`TC100`・`CC0`）を書いたものに対応しています（配列の要素、`ST`・`LT` などのデバイス、ファンクションの中では未対応）。デバイスの接点 `TS100`・`CS0` と現在値 `TN100`・`CN0` は、ST の式で読めます。カウンタの現在値は、デバイスでもラベルでも、ST で代入できます（`CN0 := 2;`・`cParts.N := 0;`）。`RST(bReset, cParts.N);` は現在値だけを `0` にします（接点は変わりません）。ほかの書込みと、コイル `TC100`・`CC0` の読出しは未対応です。ラベルの現在値 `.N` と接点 `.S` は読めます。コイル `.C` も読めます（GX Works3 と比べたのは ST に書いたものだけです）。タイマの `.N` と、`.S`・`.C` への書込みは、LD・FBD でも未対応です。LD・FBD からカウンタの `.N` へ書く形は動きますが、GX Works3 とは比べていません。未対応の書き方は、理由を出して止まります。実行条件を OFF にしたときの値、LD・FBD に書いた `.N`・`.S` の読出し、桁の多い実数の定数、`STRING` と配列を渡すマクロ型の FB の呼出し（ST・LD・FBD）を、[`samples/call-forms.gx3`](samples/call-forms.gx3)（R08EN）と [`tools/check_call_forms.mjs`](tools/check_call_forms.mjs) で GX Works3 の CPU シミュレータの値と比べています。タイマ・カウンタのラベルを途中まで進めて再起動したとき、停電保持のラベルは止まった値から続き、ほかのラベルは 0 から始まることは、[`samples/timer-restart.gx3`](samples/timer-restart.gx3) と [`tools/check_timer_restart.mjs`](tools/check_timer_restart.mjs) で確かめています（スキャンの時間が違うので、値ではなく動き方を比べます）。

FBD・LD からも呼ばれるファンクションへの構造体・配列の引数と文字列の出力引数、ファンクションの構造体・配列の出力引数、ファンクションのローカルラベル（構造体のメンバーを除く）のビット指定（`Word1.3`）、文字列の入出力引数（`VAR_IN_OUT`）には未対応です。これらを使う回路は、ブロックか FB の名前・行・理由を出して止まります。

配列の定数ラベルと、32 ビットの配列の要素のビット（`DwList[1].20`）は、R08EN の GX Works3 で確かめた範囲では変換エラーになるので（エラーコード `0x1102102E`、`0x110E1A50`・`0x110E1A51`）、対象にしていません。ほかの機種では確かめていません。

![単局試走の初期画面。GX3と試走条件を入力でき、設備シミュレーション欄は折りたたまれている](docs/images/windows-open-gx3.jpg)

**プロジェクト → 原本情報** を開くと、原本のSHA-256、ユニット構成、ユニットごとの設定と既定値（アナログ・入出力ユニットで、標準GX3に保存されているもの）、実行順、タイマ時限、ラッチ範囲、デバイス点数、CC-Link IE Controlの割付とリフレッシュ、POU、ラベルと保存時のデバイス割付を確認できます。圧縮GX3を一緒に開くと、取得できた補助ツリーの情報も表示します。**収録データ** には、設定値の解釈にまだ対応していない内部ファイルも含めて表示します。詳細は表示項目を選んだときに読み込みます。保存されたデバイス割付は、条件に合う行を100件ずつ表示します。同じ内容はREST APIの `/api/v1/projects/{id}/original/{section}` でも取得できます。

## 試走と状態の保存

- 普段は **連続運転** で監視します。気になる動きを見つけたら **一時停止** し、**1回送り** で1スキャンずつ回路と監視値を確認します。
- 途中から続けたいときは、1スキャン以上実行して一時停止し、上部ツールバーの **状態ファイル → 保存** で `.gx3state` を保存します。
- 再開するときは、同じ原本と試走設定を開き、**状態ファイル → 保存した状態から再開** でファイルを選びます。
- v0.3.0 で保存した状態も、原本・圧縮GX3・試走設定が同じなら再開できます（単独の `PID` か `PIDCONT` を使い始めた後の状態と、同じ番号の `R` と `ZR` が別に入っている状態を除きます。後者は、ファイルレジスタの `R` を使うGX3を `latch+labels` で試走したときになります。ほかに、`R32768` 以上の番地を `ADRSET` などで取ってある状態も、どこを指すか決められないので断ります）。続きは、この版の数え方で動きます。この版で保存したGX3の試走の状態は、v0.3.0 では開けません。IEC の XML の試走の状態は、v0.3.0 でも開けることがありますが、v0.3.0 の数え方で動くので、使わないでください。v0.3.0 より前の版で保存した状態は確かめていません。見本の状態 [`samples/states-v0.3.0/`](samples/states-v0.3.0/) を [`tools/check_states_v0_3_0.mjs`](tools/check_states_v0_3_0.mjs) で再開して、最初から試走したときと同じになることを確かめます。
- 前の版（v0.3.0 まで）で、**＋ラベル** の付く初期化方式（`dm+labels`・`latch+labels`）の試走から保存した状態を再開すると、STとラダーの1つの値のラベルのうち、保存までに一度も書かれていないものの値が、0から宣言した初期値に変わります。続きの計算や分岐が変わることがあるため、前の版の試走と比べるときは、再開せずに、新しい版で最初から試走してください。書かれたラベルは、0を書いたものも含めて保存した値のままです。ほかの方式の状態は変わりません。
- ウィンドウを閉じるときは、メニューの **ファイル → この試走を閉じる** を使います。

![合成GX3の試走画面。上部ツールバーに状態ファイル操作があり、中央最上段にシートとデバイスモニタのタブ、下部にM0とM1のウォッチリストが並ぶ](docs/images/windows-scan-and-state.jpg)

## 設備応答を模擬する

設備を模擬するときは、回路画面の **設備シミュレーション** メニューからモデルを選び、信号を割り付けて設定を保存します。

保存した設定を適用するには、**プロジェクト → 原本を開く → 設備シミュレーション（任意）** の **設備設定ファイル** からJSONを1件選び、GX3と一緒に開きます。v0.1.0で保存した送風機・バルブの設定も使えます。設定を適用した試走を再開するときは、同じ設備設定も指定してください。

送風機の設定（`--fan-model 設備設定.json`）では、`command`・`feedback`・`delay_ms` が主の運転アンサーです。ほかにも指令から自動で返すアンサーがあるときは、任意の `answers` に並べます。各アンサーは、指令がONのまま `delay_ms` 経つとONになり、指令がOFFになるとすぐOFFになります。アンサーの書込先（X）は重複できません。

```json
{ "version": 1, "command": "Y70", "feedback": "X50", "delay_ms": 400,
  "answers": [ { "command": "Y72", "feedback": "X55", "delay_ms": 200 } ] }
```

応答の故障は `POST /api/v1/runs/1/commands` の `fan_stuck_off`（OFF固着: 始動しても返らない）、`fan_stuck_on`（ON固着: 停止後も返り続ける）、`fan_recover`（解除）で入れます。`"feedback": "X55"` で対象のアンサーを選び、省略すると主のアンサーです。設備にない番地は拒否します。状態の `fan_stuck_off`・`fan_stuck_on` は主のアンサー、`fan_answer_faults`（例: `{"X55": "stuck_on"}`）はほかのアンサーの故障です。ON固着はセンサーだけの故障なので、アナログ応答は指令に従い、停止中は0です。

![GX3を開く画面で設備シミュレーションを展開すると、共通の設備設定ファイル欄が表示される](docs/images/windows-equipment-settings.jpg)

## 主な機能

| 機能 | 使い方 |
| --- | --- |
| 回路監視 | プロジェクトツリーでラダー、FBD、STのシートを開き、中央上部のタブで切り替えます。 |
| デバイスモニタ | 文書と同じ位置の **デバイスモニタ** タブで連続番地を確認します。データ型はビット、16・32ビット整数、REALから選び、表示形式を切り替えられます。 |
| ウォッチリスト | 任意の番地や対応するスカラーラベルを登録し、行ごとに表示形式を切り替えられます。4つのリストをファイルに保存できます。変更を許可した番地は、一時停止中に次スキャンの入力を予約できます。 |
| スキャン履歴 | **スキャン履歴** で過去のスキャンを選び、その時点の値を見返します。 |
| 設備応答の模擬 | 設備モデルを割り付け、GX3と設備設定を一緒に開いて指令に対する応答を確認します。 |
| 多局試走 | メニューの **試走 → 多局試走を開く** から、複数局のGX3を選びます。 |

<details>
<summary>ソースからWindowsデスクトップ版を作る</summary>

RustのWindows MSVCツールチェーン、Node.js、pnpmを用意します。Windows x64版の `xml2.lib`、`sqlite3.lib`、`libxml2.dll`、`sqlite3.dll` を `rust/target/native` に用意し、リポジトリのルートから次を実行します。

```powershell
pnpm.cmd --dir apps/scan-monitor install --frozen-lockfile
pwsh -File tools/build_scan_monitor_windows.ps1
```

生成された `rust/target/scan-monitor-windows/SCAN-monitor.exe` を起動します。

</details>

## STからラダー・FBDを生成する試作

短いSTをCLIでLD・FBDに変換し、同じ入力で試走できます。[使い方と合成サンプル](samples/st-diagrams/README.md)

## IECのXMLで構造体を使う試作

PLCopen XML（IEC 61131-10）は、GX3に変換せずにそのまま試走できます。STの本文とLD・FBDの端子で、構造体のラベルを使えます。

- 入れ子の構造体、構造体の配列、メンバーの配列（1次元）を、`Lanes[1].TRACK[2].PX` のように読み書きできます。配列や構造体の全体の代入と、STのFBの `VAR_IN_OUT` に渡すこともできます。構造体1つ（ラベルか、添字が整数定数の要素）と配列の全体は、FBの入力と出力にも渡せます。
- STの添字には、変数や計算（`Lanes[No + 1].ID`、`Table[Order[No]]`）も書けます。LD・FBDの端子の添字は定数だけです。メンバーの型は `BOOL`・`INT`・`WORD`・`DINT`・`REAL` と、それらの配列、構造体です。
- 構造体・メンバー・ラベル・FB・プログラムの名前には、日本語も使えます。GX Works3と同じく、大文字と小文字は全角の英字でも同じ名前、半角と全角、ひらがなとカタカナは別の名前とみなします。日本語の名前を含むXMLは、GX3への書込みと `--compare-plcopen` では未対応として止めます。
- 次は未対応で、止めます：構造体の初期値、ファンクションでの構造体、FBの入力・出力に、添字が変数の構造体の要素を渡す形、LD・FBDで配列・構造体の全体を変数から変数へ直に結ぶ形、本文がFBDのマクロ型のFBにSTから配列・構造体を渡す形、入力の配列・構造体を省いた呼出し、FBのインスタンスの中へ外から書く形（命令の出力に書いた形と、インスタンスの出力を渡した入力へマクロ型のFBの本文で書く形も）。構造体を含むXMLは、GX3への書込みと `--compare-plcopen` でも未対応として止めます。
- 同じ構造体や重なる部分を、1回の呼出しで2つの `VAR_IN_OUT` に渡すと止めます。構造体の出力が、ほかの出力か `VAR_IN_OUT` と重なるときも止めます。入力とは重なっても動きます。

見本は [`samples/iec-structs/build.mjs`](samples/iec-structs/build.mjs) で作れます。同じXMLをGX Works3に取り込んで全変換した [`samples/iec-structs.gx3`](samples/iec-structs.gx3)（R08EN）の試走と、両方が先に決めた期待値に一致することを、[`tools/check_iec_structs.mjs`](tools/check_iec_structs.mjs) で確かめています。どちらもこのシミュレータの結果で、GX Works3のCPUシミュレータの値とはまだ比べていません。

STでは、`IF` のほかに `FOR`・`CASE` を使えます。

- `FOR` の制御変数は `INT` のラベルです。`BY` には、定数、変数、添字が定数の配列の要素を書けます。本文で `BY` の値を変えると、変数はその回から、配列の要素は次の回から効きます。`BY` に書いた計算式・構造体のメンバーと、終わりの値に書いた関数の呼出しは未対応です。
- `CASE` の値は整数の定数と範囲（`2..5:`）です。
- 添字が宣言の範囲を外れると `index_out_of_range` で、1つの `FOR` が10万回、入れ子の `FOR` が合計100万回を超えてまわると `loop_limit` で止まります。
- FBの出力と `VAR_IN_OUT` に書いた要素の添字は、計算なら呼ぶ前の値、変数だけなら呼んだ後の値を使います。入れ子の添字（`Table[Order[No]]`）は、FBの出力と `VAR_IN_OUT` では未対応です。構造体・配列を `VAR_IN_OUT` に渡すときの添字は定数だけです。同じ配列の要素を2つの `VAR_IN_OUT` に渡すとき、片方でも変数の添字なら止めます。
- `EXIT` は、いちばん内側の `FOR` を抜けます。制御変数は、抜けた回の値のままです。入れ子の `FOR`・`CASE` の中・`ELSE` の中・`END_IF` などのすぐ後の `EXIT` も、GX3の試走では、GX Works3のCPUシミュレータの値と比べています。GX3では、`WHILE`・`REPEAT` を抜ける形も同じです（[`tools/check_st_exit.mjs`](tools/check_st_exit.mjs)、[`samples/st-exit.gx3`](samples/st-exit.gx3)・[`samples/st-exit-after-block.gx3`](samples/st-exit-after-block.gx3)）。
- `RETURN`・`WHILE`・`REPEAT` は、IEC XMLの試走では未対応です。
- これらを含むXMLは、GX3への書込みと `--compare-plcopen` でも未対応として止めます。

[`tools/check_iec_st_control.mjs`](tools/check_iec_st_control.mjs) は、GX Works3のCPUシミュレータで値を確かめたGX3の見本（`st-for-range`・`st-case-label`・`st-nested-index`・`st-fb-index`）のSTを、読める形に直したXML（[`samples/iec-st-control/build.mjs`](samples/iec-st-control/build.mjs)）で試走し、同じ値になることを確かめます。直したのは、グローバルラベルをローカルラベルやデバイスに、定数ラベルを数字に、WORDをINTにした所などです。同じXMLをGX Works3に取り込んで全変換した [`samples/iec-st-control.gx3`](samples/iec-st-control.gx3)（R08EN）も、同じ期待値で試走します。直した後の見本は、GX Works3のCPUシミュレータでは動かしていません。

STの式では、次の型と演算を使えます。

- 型は `BOOL`・`INT`・`WORD`・`DINT`・`REAL` です。`DWORD`・`TIME`・文字列は未対応です。
- `+`・`-`・`*`・`/` は `INT`・`WORD`・`DINT`・`REAL`、`MOD` は `INT`・`WORD`・`DINT`、比較（`=`・`<>`・`<`・`<=`・`>`・`>=`）は全部の型（`BOOL` は `=` と `<>` だけ）、`AND`・`OR`・`XOR`・`NOT` は `BOOL` と `WORD` で使えます。`WORD` は符号なしで計算し、比べます。`**` は未対応です。
- 型変換は、`BOOL`・`INT`・`WORD`・`DINT` のあいだの `WORD_TO_INT` の形です（`EN`・`ENO` の付く形は未対応）。違う型は自動で変換せず、変換を書かないと止めます。
- 数字（`100`・`-5`・`16#FFFD`）は、使う所の型に合わせます。型の範囲を超える数字は止めます。`Mark + (1 + 2)` のように、数字とワードデバイスだけでできた部分の計算も、使う所の型で計算します。ただし、`AND`・`OR`・`XOR`・`NOT` の中に数字だけの四則（`Mark AND (16#FFFF - 16#FF)`）は書けません。GX Works3で変換エラー（`0x11041F23`）になるのを確かめたのは `AND` と引き算の組だけで、ほかの組は、エラーの文から同じと考えて止めています。定数のラベルは、宣言した型のままです。`H100` は `16#100` と同じです。`H` の次が数字のものだけで（`HFF` は `H0FF` と書きます）、同じ名前のラベルを宣言すると、ラベルとして読みます。`2#`・`8#`・`INT#5` は未対応です。
- 小数点のある数字（`1.5`・`-0.25`・`1.5E-3`）は `REAL` の定数です。小数点の両側に数字が要ります（`1.`・`.5`・`1E3` は止めます）。値は、GX Works3と同じく、`REAL` にしてから有効7桁に丸めます（`16777217.0` は `16777220` になります）。定数ラベルも同じです。GX Works3が `LREAL` とみなして変換エラーにする大きさの数（`3.4028236E+38` 以上、`1.1754945E-38` 以下。0は書けます）は止めます。`REAL` の所に `1` のような整数は書けず、`1.0` と書きます。見本は [`samples/iec-real/build.mjs`](samples/iec-real/build.mjs) と、そのXMLをGX Works3に取り込んで全変換した [`samples/iec-real.gx3`](samples/iec-real.gx3)（R08EN）で、[`tools/check_iec_real.mjs`](tools/check_iec_real.mjs) が、どちらの試走もGX Works3のCPUシミュレータで読んだ値と比べます。
- `-nMin`・`-(A - B)`・`-FC(A)` のように、名前・かっこ・関数の呼出しに `-` を付けられます（`INT` の値だけ）。`-(-32768)` は、GX Works3のCPUシミュレータと同じく `-32768` です。GX Works3と比べたのは `D0 := -nMin;` と `D0 := -(nMin);` だけです。`DINT`・`WORD`・`REAL` の値は `0 - A`（`REAL` は `0.0 - A`）と書いてください。`-(1 + 2)` のように数字だけのかっこと、`FOR` の `BY`・`CASE` の値・LD・FBDの端子では使えません。[`tools/check_iec_negate.mjs`](tools/check_iec_negate.mjs) で確かめています。
- `D0` のようなワードデバイスは、相手に合わせて `INT` か `WORD` として読み書きします。`DINT`・`REAL` には、番地を割り付けたグローバルラベルを使います。
- 呼び出した関数が、同じ式で読むデバイスや変数を書き換えるときは、GX Works3と同じ順に読みます。`D100 + FN_BUMP(1)` の `D100` のようにそのまま書いたものは呼出しの後、`(D100 + 1) + FN_BUMP(1)` のように計算したものは呼出しの前の値です。型変換した値と `-D100` も計算したものに入ります。配列の要素、構造体のメンバー、`Z` で修飾したデバイスは、そのまま書けば呼出しの後の値です。FBの入力も同じです。関数の入力は、変数・デバイスと計算した値だけを比べています。`(D100 = 10) AND (FN_BUMP(1) = 11)` や `D110.3 OR …` のような条件は、出力引数の無い関数なら呼出しが先です。出力引数のある関数なら、`M100` のように単独で書いた `BOOL` は呼出しの後、比較と `NOT M100` は呼出しの前の値です。出力引数の無い関数でも、条件の中の `D100 + 1` などの計算、添字が変数の配列の要素、`AND` の左に書いた `OR` のかたまりは、呼出しの前の値を使います。[`tools/check_iec_call_order.mjs`](tools/check_iec_call_order.mjs) で、123件を `samples/st-function-forms` と `samples/iec-call-order/operands.json` の値と比べています。値の順を比べていない形（`OR` の左に書いた `AND` のかたまり、出力引数のある関数と配列の要素や `Z` で修飾したデバイスとの組、関数の入力の配列の要素、`ADD(D100, FN_BUMP(1))` など）は、関数が読む値を書き換えるときだけ止めます。
- 0で割ると `division_by_zero`（演算エラーで続ける設定なら、その文を飛ばして続けます）、`DINT_TO_INT` で `INT` に入らない値は `conversion_out_of_range` で止まります。
- ワードのビットは、`Label.0`〜`Label.F`（16進の1桁）で読み書きできます。`INT`・`WORD` の変数、配列の要素（`List[Pos].0`）、構造体のメンバー（`ITEMS[1].ID.3`）、ワードデバイス（`D0.F`。`Z` を除く）に使え、LD・FBDの接点・コイル・端子にも書けます。同じ名前のメンバーがあれば、メンバーとして読みます。`DINT` のビットと、定数のビットは未対応です。FBの出力と `VAR_IN_OUT` には、GX Works3とまだ比べていないので渡せません。
- インデックスレジスタ `Z` で修飾したデバイス（`D200Z0`・`W100Z0`・`M200Z1`）は、STの式の中と代入先に書けます。GX3のSTと同じ読み書きの仕組みを使い、`Z` は符号付きの `INT` として番地に足します。番地が負になると `device_out_of_range` で止まりますが、XMLにはデバイス点数が無いので、点数を超えたことは分かりません。LD・FBD、FBの出力と `VAR_IN_OUT`、`FOR` の終わりの値と `BY`、`D0Z0.3` のようなビット、`LZ` での修飾は未対応で、理由を出して止めます。同じ名前のラベルを宣言すると、ラベルとして読みます。
- LD・FBDの端子に、これらの演算と型変換は書けません。`WORD` の変数や、これらの演算（`INT` の `/` と比較を除く）・ワードのビット・本文の実数の定数を含むXMLは、GX3への書込みと `--compare-plcopen` でも未対応として止めます。

CPUの時計は、`DATERD(EN, d);` で読めます。書き方と入る値は[GX3のSTと同じ](#plcの時計をplcの回路で合わせる)で、`d` は要素が7つ以上ある1次元の `INT` か `WORD` の配列ラベルです。デバイス（`D0`）と配列の途中は指定できず、ファンクションの中では使えません。

[`tools/check_iec_word.mjs`](tools/check_iec_word.mjs) は、2つのXMLと1つのGX3を試走して確かめます。1つは上の `st-operation-order` の取込み用XMLで、期待値はGX Works3のCPUシミュレータで読んだ値です（`WORD` の四則と比較、`<>`、`XOR`、`WORD_TO_INT`・`INT_TO_WORD`、16進の定数）。もう1つの [`samples/iec-word/build.mjs`](samples/iec-word/build.mjs) は、符号の付いた割り算と余り、`DINT`・`REAL`、残りの型変換、`DATERD` の見本です。こちらの期待値は試走の前に手で計算したもので、XMLをGX Works3に取り込んで全変換し（エラー0・警告0）、CPUシミュレータで読んだ値とも一致しました（時計は値が違うので、並びと進み方を比べています）。そのプロジェクト [`samples/iec-word.gx3`](samples/iec-word.gx3) も同じ期待値で試走します。実機では確かめていません。

[`tools/check_iec_word_bits.mjs`](tools/check_iec_word_bits.mjs) は、ワードのビットを確かめます。`st-for-limit`・`st-nested-index`・`st-data-access` の取込み用XMLのうちビットを使うプログラムは、期待値がGX Works3のCPUシミュレータで読んだ値です。デバイスのビット、FBの中のビット、数字だけの計算の [`samples/iec-word-bits/build.mjs`](samples/iec-word-bits/build.mjs) は、試走の前に手で計算した値で、XMLをGX Works3に取り込んで全変換し（エラー0・警告0）、CPUシミュレータで読んだ値とも一致しました。そのプロジェクト [`samples/iec-word-bits.gx3`](samples/iec-word-bits.gx3)（R08EN）も同じ期待値で試走します。実機では確かめていません。

[`tools/check_iec_index_register.mjs`](tools/check_iec_index_register.mjs) は、`Z` で修飾したデバイスの見本 [`samples/iec-index-register/build.mjs`](samples/iec-index-register/build.mjs) を確かめます。GX Works3 1.130で変換した [`samples/iec-index-register.gx3`](samples/iec-index-register.gx3) も同じ期待値で確かめます。`D` と `M` の値は、GX Works3のCPUシミュレータとも一致しました（`B` と `W` は読んでいません）。

日本語の名前の見本は [`samples/iec-japanese-names`](samples/iec-japanese-names/build.mjs) と、それをGX Works3（R08EN）に取り込んで全変換した [`samples/iec-japanese-names.gx3`](samples/iec-japanese-names.gx3) です。どちらも [`tools/check_iec_japanese_names.mjs`](tools/check_iec_japanese_names.mjs) で、GX Works3のCPUシミュレータの値と比べています。GX Works3では `カウンタ`・`タイマ`・`ポインタ`・`ビット`・`文字列`・`時間` なども予約語で、ラベルの名前に使うと変換エラーになります。`--check-plcopen-names` は、これらの語と、GX Works3のマニュアル（SH-081214 付録4）のラベル名の一覧にある語（`ACTION`・`STEP`・`ON`・`NONE` など）を、プログラム・FBの変数、グローバルラベル、構造体のメンバーの名前で見つけます。プログラム・FBなどの名前では、マニュアルが一部は使えるとしている語（`ACTION`・`STEP` など）は見ません。`VAL`・`BON` のような命令・汎用FUN・汎用FBの名前も、値を比べた命令の表にあるものを、変数・グローバルラベル・メンバーの名前で見つけます。表に無い命令と、構造体そのものの名前は見ないので、最後はGX Works3の変換で確かめてください。試走では止めません。

グローバルラベルと定数も使えます。

- グローバルラベルの型は `BOOL`・`INT`・`WORD`・`DINT`・`REAL` と、それらの配列、構造体です。定数でないラベルの初期値、FBのインスタンスは未対応です。
- グローバルラベルには番地（`D500`・`M100`・`W1E` など）を割り付けられます。1つの値か1次元の配列だけで、`DINT`・`REAL` は1つで2ワード使います。`BOOL` は、1つずつならワードのビット（`D10.5`。`.A`〜`.F` も）にも割り付けられます（要素が1つでも配列と、停電保持のラベルは除く。見本は [`samples/label-word-bits/build.mjs`](samples/label-word-bits/build.mjs)）。桁指定（`K4M0`）、`Z`・`V`・`DX`・`DY` は未対応です。CPUのデバイス点数を超えていないかは確かめません。
- 構造体のグローバルラベルは、メンバーごとに番地を割り付けられます（GX Works3の「構造体デバイス設定」。XMLでは `VariableStructDeviceAssignment` の `Member`）。中の構造体のメンバーと、配列のメンバーにも使えます。番地の無いメンバーは、GX Works3と同じくラベルのメモリに置きます。メンバーどうしの番地が重なる割付（ワードと、そのビットなど）も読み、全体を代入するとGX Works3と同じくメンバーの順に書きます。写す元と先の番地が一部だけ重なるときも、構造体はメンバーの順に1つずつ、配列（構造体の中のものも）は全部を読んでから書きます。見本は [`samples/bit-args/build.mjs`](samples/bit-args/build.mjs)・[`samples/macro-structs/build.mjs`](samples/macro-structs/build.mjs) と、GX Works3で全変換した [`samples/bit-args.gx3`](samples/bit-args.gx3)・[`samples/macro-structs.gx3`](samples/macro-structs.gx3) で、[`tools/check_bit_args.mjs`](tools/check_bit_args.mjs) がCPUシミュレータの値と比べます。`REAL` の配列で番地が一部だけ重なる代入は、GX Works3と比べていないので止めます。
- 構造体の配列のグローバルラベルは、先頭の番地と1要素ごとの間隔で割り付けられます（XMLでは `Array` の `wordAddress`・`wordOffset`・`bitAddress`・`bitOffset`）。1要素の中は、宣言の順にすき間なく並びます。`BOOL` はビットの番地から、ほかの型はワードの番地から別々に数え、中の構造体と配列もそのまま続きます。ワードとビットの片方だけを割り付けると、もう片方はラベルのメモリに置きます。ビット指定（`isBitDesignation`）では、`BOOL` もワードの並びに入り、続いた `BOOL` が1ワードをビット0から分け合い、16個を超えると次のワードへ続きます。中の構造体の先頭の `BOOL` は、前の `BOOL` と同じワードに入り、構造体の後は次のワードから始まります。構造体の配列は、先頭のビットの位置も含めて同じ並びを、ワード単位で繰り返します。変数の添字の読み書きと、要素や配列の丸ごとの代入は、同じワードのほかのビットを変えません。構造体の中の、構造体の配列にも使えます。見本は [`samples/struct-array-addresses`](samples/struct-array-addresses/build.mjs) の6本と、GX Works3で全変換した `samples/struct-array-addresses*.gx3` で、[`tools/check_struct_array_addresses.mjs`](tools/check_struct_array_addresses.mjs) が、GX Works3 1.130（R08EN）のCPUシミュレータで読んだ値と比べます。間隔が1要素の点数より小さい割付と、ビット指定で `BOOL` だけの構造体のすぐ後に `BOOL` で始まる構造体が続く割付は、GX Works3 と比べていないため止めます（GX3では、その中に構造体の配列があるときに止めます）。
- 定数は、グローバルでもローカル（`VAR CONSTANT`）でも、`BOOL`・`INT`・`WORD`・`DINT`・`REAL` の1つの値です。`INT` の定数は、`FOR` の範囲と `BY`、`CASE` の値、配列の添字にも書けます。配列の宣言の範囲には書けません。
- グローバルラベルと同じ名前のローカルラベルがあると止めます。
- FUNの中では、グローバルラベルもグローバルの定数も使えません（GX Works3も変換エラーにします）。引数で渡します。
- `VAR_IN_OUT` に渡したグローバルラベルやデバイスを、そのFB（中のFBや、呼ぶFUNも含む）の本文でも直に使う呼出しは、値を写して試走する形では止めます。サブルーチン型のFBと、配列・構造体の全体や添字が変数の要素を渡す形です。同じ場所を2つの `VAR_IN_OUT` に渡す呼出しは、どの形でも止めます。名前が違っても、番地が重なれば止めます。書いた値がどちらになるかを、GX Works3とまだ比べていないためです。
- マクロ型のFB（XMLの `functionBlockType` が `macro`）は、変数を1つ書いた引数（入力に書いたワードのビットも含む）を写さず、本文から直に読み書きします。ワードのビットを渡した入力に、本文で書き込むXMLは止めます。写さない引数の値は、FBのインスタンスのメンバーには入りません。式、添字が変数の配列の要素、停電保持の出力と、サブルーチン型や種別の書かれていないFBは、呼出しの前後で写します。[`tools/check_iec_macro_fb.mjs`](tools/check_iec_macro_fb.mjs) で、両方の種別をGX Works3のCPUシミュレータの値と確かめています。構造体1つを渡す入力・出力・`VAR_IN_OUT` も、本文から直に読み書きします。LD・FBDからの呼出し、LD・FBDの本文に渡す1つの値、配列の全体を渡す `VAR_IN_OUT` は比べていないため、マクロ型でも写します
- FBの入力・出力には、構造体のラベルと、添字が整数定数の要素を渡せます。入力の構造体を省いた呼出しは、XMLの試走では止めます。GX3の試走では動きます。見本は [`samples/struct-ports/build.mjs`](samples/struct-ports/build.mjs) と、GX Works3で全変換した [`samples/struct-ports.gx3`](samples/struct-ports.gx3) で、[`tools/check_bit_args.mjs`](tools/check_bit_args.mjs) がCPUシミュレータの値と比べます
- FBの入力・出力には、配列の全体（構造体の配列も）も渡せます（要素の型と添字の範囲が同じもの）。サブルーチン型は、呼出しの前後で写します。本文が書かない出力の要素には、インスタンスの値が入ります。STからマクロ型のFBを呼ぶときは、配列・構造体とも写さず、本文（STかLD）から直に読み書きします。本文が書かない出力の要素には引数の元の値が残り、インスタンスのメンバーは変わりません。写して渡すほかの引数（添字が変数の要素に書く出力、停電保持の出力、配列の全体を渡す `VAR_IN_OUT`、LDの本文に渡す1つの値など）と重なる呼出しは止めます。見本は [`samples/iec-array-ports/build.mjs`](samples/iec-array-ports/build.mjs) で、[`tools/check_iec_array_ports.mjs`](tools/check_iec_array_ports.mjs) が値を確かめます。マクロ型の1つの形（`D110` から）と、本文がSTとLDの両方の種別（`ITSELF`）は、GX Works3のCPUシミュレータの値と同じになることを確かめています。ほかは手で決めた値です
- LD・FBDでは、配列・構造体のラベルをFBの入力の端子に、出力の端子を同じ型のラベルか次のFBの入力に結べます。入力の値は、その変数を評価する所で読みます。LD・FBDからの呼出しでは、マクロ型でも配列・構造体を写し、引数の重なりは確かめません。見本は [`samples/iec-diagram-ports/build.mjs`](samples/iec-diagram-ports/build.mjs) で、[`tools/check_iec_diagram_ports.mjs`](tools/check_iec_diagram_ports.mjs) が値を確かめます。配列の入力と出力のあるマクロ型のFBを、LDとFBDから1回ずつ呼んだ値は、GX Works3のCPUシミュレータの値と同じになることを確かめています。ほかは手で決めた値です
- LD・FBDの本文でも、FBのインスタンスの出力（BOOLの接点、数値、構造体のメンバー、添字が整数定数の配列の要素、FBの入力に結ぶ配列・構造体の全体）を `Unit.Dest.PX` のように読めます。読むのは接点・入力の変数を評価する所なので、そのインスタンスを最後に呼んだときの値です（そのスキャンでまだ呼んでいなければ、前のスキャンの値）。LDから呼んだマクロ型のFB（本文はST）で、数値の出力を変数1つだけに結ぶと、本文はその変数に直に書き、インスタンスの値は変わりません。結ばない出力の値は、インスタンスに入ります。結んだ変数が、同じ呼出しの `VAR_IN_OUT` か、写して渡すほかの出力の送り先と重なる呼出しは、GX Works3と比べていないため止めます。それ以外の形で結んだマクロ型の出力（FBDからの呼出し、`BOOL`・配列・構造体・停電保持の出力、結線の先が2つ以上かFBの入力）は、GX Works3と比べていないため、同じ本文でインスタンスからも読むと止めます。見本は [`samples/iec-diagram-reads/build.mjs`](samples/iec-diagram-reads/build.mjs) で、[`tools/check_iec_diagram_reads.mjs`](tools/check_iec_diagram_reads.mjs) が値を確かめます。LDから呼んだマクロ型（`D110`～`D115`）は、GX Works3のCPUシミュレータで見た動きと同じです。ほかは手で決めた値です
- STの本文では、呼出しの後で、FBのインスタンスの出力を `Unit.Dest.PX`・`Unit.Nums[No]`・`Copy := Unit.Dest` のように読めます。マクロ型のFBでは、引数に書いた出力の値はインスタンスに入りません（停電保持の出力は入ります）。引数の名前を書かない呼出し `Unit(6, D150, Kept)` は、入力と出力を宣言の順に全部書いたときだけ動きます。GX Works3も、数が足りないと変換エラーにします。見本は [`samples/instance-reads/build.mjs`](samples/instance-reads/build.mjs) と、GX Works3で全変換した `samples/instance-reads*.gx3` の3つで、同じ `check_bit_args.mjs` が、XMLとGX3の両方をCPUシミュレータの値と比べます
- これらを含むXMLは、GX3への書込みと `--compare-plcopen` でも未対応として止めます。

見本は [`samples/iec-globals/build.mjs`](samples/iec-globals/build.mjs) で作れます。それをGX Works3に取り込んで全変換した [`samples/iec-globals.gx3`](samples/iec-globals.gx3) もあり、[`tools/check_iec_globals.mjs`](tools/check_iec_globals.mjs) が両方を同じ期待値と比べます。`FOR`・`CASE` の3つのプログラムは、GX Works3のCPUシミュレータで値を確かめた見本（`st-case-label`）と同じ値になります。ほかの値は手で決めたもので、CPUシミュレータの値とはまだ比べていません。番地の割付の見本は [`samples/iec-addresses/build.mjs`](samples/iec-addresses/build.mjs) で、それをGX Works3に取り込んで全変換した [`samples/iec-addresses.gx3`](samples/iec-addresses.gx3)（R08EN）と両方を、[`tools/check_iec_addresses.mjs`](tools/check_iec_addresses.mjs) が同じ期待値と比べます。`TYPES` と `SHOW` のほかは、CPUシミュレータで値を確かめた見本（`st-case-label`・`st-fb-index`）の本文と割付です。構造体のメンバーの番地の見本は [`samples/iec-struct-addresses/build.mjs`](samples/iec-struct-addresses/build.mjs) です。GX Works3 1.130（R08EN）に取り込んで全変換し、CPUシミュレータで値を読みました。[`tools/check_iec_struct_addresses.mjs`](tools/check_iec_struct_addresses.mjs) が、XMLと全変換した [`samples/iec-struct-addresses.gx3`](samples/iec-struct-addresses.gx3) の両方の試走を、その値と比べます。

停電保持（`retain="true"`）の変数も使えます。

- 指定できるのは、グローバルラベル、プログラムとFBのローカル変数、FBの出力です。構造体と配列は全体が、FBの変数はインスタンスごとに残ります。
- `--initial latch` を付けて `--monitor` で開くと、CPU再起動で値が残ります。既定の `zero` では、GX3と同じくCPU再起動を使えません。
- XMLにはCPUパラメータが無いので、ラッチ範囲は `--cpu-settings` のJSONの `latch_ranges` で渡します（書き方は「CPUパラメータの一部をGX3に書き込む試作」と同じで、`B`・`D`・`W`・`ZR`。`ZR` の範囲は `R` にも働き、`R` の範囲は書けません。ファイルレジスタの容量を超えていないかは確かめません）。渡さなければラッチ範囲は無いものとして扱い、残るデバイスは `L` だけで、`D`・`M` などは0に戻ります。
- 番地を割り付けた停電保持のグローバルラベルは、`B`・`D`・`W`・`L`・`R`・`ZR` に割り付けられます。値を残すのは、ラベルではなくデバイスのラッチ範囲です。`--initial latch` では、ラベルの全体が `latch_ranges` に入っていなければ、入っていない番地を出して止めます（`L` は範囲が要りません。`R` は `ZR` の範囲で確かめます。`ZR` の範囲で残る値は、GX Works3と比べていません）。既定の `zero` ではCPU再起動が無いので、`latch_ranges` が無くても試走できます。
- 1局だけの電源の入れ直しでも残ります。`--multi` の設定にはXMLを直に書けないので、`--initial latch --export-ir` で書き出したJSONを指定します。
- FBの入力・`VAR_IN_OUT`・一時変数・ファンクションの変数・定数・FBのインスタンスそのものには指定できません。理由を出して止まります。
- 停電保持の変数を含むXMLは、GX3への書込みと `--compare-plcopen` でも未対応として止めます。

見本は [`samples/iec-retain/build.mjs`](samples/iec-retain/build.mjs) で作れます。[`tools/check_iec_retain.mjs`](tools/check_iec_retain.mjs) は、その再起動の前後の値を、GX Works3のCPUシミュレータで値を確かめたGX3の見本（`retain-local.gx3`）と比べます。同じXMLをGX Works3に取り込んで全変換した [`samples/iec-retain.gx3`](samples/iec-retain.gx3)（R08EN）も、同じ期待値と比べます。期待値は、このGX3をGX Works3のCPUシミュレータで STOP → RESET → RUN した前後の値と一致しています（`BOOL`・`INT`・`DINT`・`REAL`、構造体の配列、変数の添字で書いた要素を含む）。

番地を割り付けた停電保持のラベルの見本は [`samples/iec-latch-address/build.mjs`](samples/iec-latch-address/build.mjs) と、ラッチ範囲の [`settings.json`](samples/iec-latch-address/settings.json) です。[`tools/check_iec_latch_address.mjs`](tools/check_iec_latch_address.mjs) は、XMLと、GX Works3 1.130で変換した [`samples/iec-latch-address.gx3`](samples/iec-latch-address.gx3) の、再起動の前後の値を確かめます。残る値と消える値は、GX Works3のCPUシミュレータで STOP → RESET → RUN した前後とも一致しました。

```powershell
.\gx3sim.exe --monitor project.xml --initial latch --cpu-settings settings.json
```

プログラムの実行種別は、スキャンのほかに、初期・定周期・イベント・待機・実行タイプなしを読めます。

- 初期（`initial`）のプログラムは、初回・CPU再起動・リセットの後の最初の1スキャンに、書いた順で1回ずつ動きます。スキャンのプログラムは次のスキャンから動きます。`SM402` は、初期のプログラムの間と、スキャンのプログラムの最初の1回の両方でONです（`SM403` はその逆）。GX Works3のCPUシミュレータで確かめた動きです。
- CPUのマニュアルでは、初期のプログラムでタイマを使えません。このシミュレータでは確かめないので、書いても止まりません。
- 待機（`standby`）と実行タイプなし（`noExecution`）のプログラムは動かしません。どれを動かさなかったかは画面に出ます。XMLでは、そのプログラムの中身も読まないので、未対応の書き方があっても止まりません。そこからだけ呼ばれるFB・ファンクションは読むので、未対応の書き方があれば止まります。
- XMLには、スキャンのプログラムが1つは要ります。
- 定周期（`fixedScan`）とイベント（`event`）は、XMLに周期や起動の条件が無いので、設定のJSONを一緒に渡します（下の「定周期とイベントの設定」）。
- GX3でも、初期のプログラムを同じように試走できます。SFCを含むプロジェクトの初期のプログラムは未対応です。
- スキャンのほかの実行種別を含むXMLは、GX3への書込みと `--compare-plcopen` でも未対応として止めます。

見本は [`samples/iec-execution/build.mjs`](samples/iec-execution/build.mjs) で作れます。それをGX Works3に取り込んで全変換した [`samples/iec-execution.gx3`](samples/iec-execution.gx3)（R08EN）と両方を、[`tools/check_iec_execution.mjs`](tools/check_iec_execution.mjs) が、CPUシミュレータで読んだ値と比べます。実行タイプなしと、`SM402`・`SM403` のほかの特殊リレーは、GX Works3と比べていません。

GX3の試走でも、STのFBの引数に構造体を渡せます（添字は定数だけ）。同じ構造体や重なる部分を2つの `VAR_IN_OUT` に渡すと、GX Works3の値と比べていないため止めます。LD・FBDでの、構造体の中の構造体の配列（`Lanes[1].TRACK[2].PX`）は未対応です。

```powershell
node samples/iec-structs/build.mjs structs.xml
.\gx3sim.exe --monitor structs.xml
```

### PLCopen XMLからGX3を作る手順を出す

XMLから全変換済みのGX3を作り、XMLの試走と比べるまでの手順を、作業フォルダーの今の状態と一緒に出します。gx3simのコマンドと、GX Works3での画面操作（新規作成、保存、全変換、XMLの取込み）の両方が、順に並びます。

```powershell
.\gx3sim.exe --plcopen-guide project.xml 作業フォルダー R04CPU 手順.md
```

- CPUは `R04CPU` か `R08ENCPU` です。標準出力はJSONで、4番目を書くとMarkdownも保存します。前に出した手順のファイルは置き換え、ほかのファイルには上書きしません。
- 途中のファイルは、作業フォルダーの決まった名前（手順に出ます）で置きます。手順を1つ終えて出し直すと、ファイルを読んで状態が変わります。XMLを直すと、作り直しが要る手順が「違う」になります。
- 全変換が通っただけでは「照合済み」になりません。GX3を読み戻してXMLと比べ、試走の値を `--compare-plcopen` で比べます。`--compare-plcopen` の最後に書いた `結果.json` を、この手順が読みます。比べ直すと、前の `結果.json` は置き換えます。試験定義の `sha256` は、`--set-compare-hashes` で今のファイルの値を入れます。全変換のエラーと警告の件数は、画面で見ます。
- ST・LD・FBDの骨組みと本文をgx3simが書ける範囲のXMLでは、GX Works3では保存と全変換だけをします。書けないXMLでは理由を出し、GX Works3にXMLを取り込む手順に変えます。取込みで入るのはSTの本文だけです。
- GX3への書込みで使えるSTの演算は、`+`・`-`・`*`・`/`、`AND`・`OR`・`NOT` と、6つの比較（`INT`）です。FBDの `SUB` はまだ書けません。
- 見本は [`samples/iec-tank-pump`](samples/iec-tank-pump/build.mjs)（ST・LD・FBDのプログラム・FB・ファンクション）と、この手順でR04CPU用に作って全変換した（エラー0・警告0）[`samples/iec-tank-pump.gx3`](samples/iec-tank-pump.gx3) です。[`tools/check_iec_tank_pump.mjs`](tools/check_iec_tank_pump.mjs) が、両方の試走を手で計算した値と比べます。同じ入力をGX Works3のCPUシミュレータにも入れ、スキャンの回数で決まる2点を除く11点が一致しました。実機では確かめていません。

### 定周期とイベントの設定

GX3の試走では、CPUパラメータに保存された周期と起動の条件を使います。IEC XMLには周期も条件も無いので、プログラムファイルの名前ごとに `programs` に書き、`--cpu-settings` で渡します。

```powershell
.\gx3sim.exe --monitor project.xml --cpu-settings settings.json
```

```json
{
  "programs": {
    "FAST": { "fixed_scan": "10ms" },
    "ON_M50": { "event": { "bit_on": "M50" } },
    "EVERY_5S": { "event": { "elapsed": "5s" } }
  }
}
```

| 指定 | 動き | 書ける値 |
|---|---|---|
| `fixed_scan` | 周期が来るたびに動く。周期がスキャンより短ければ、1スキャンの間に複数回動く | 0.5～60000ms（0.5ms単位）、1～60s |
| `bit_on` | 自分の順番が来たときに、そのビットがONなら動く | `X`・`DX`・`Y`・`M`・`L`・`F`・`SM`・`B`・`SB` と、`D10.F` のような `D`・`SD`・`W`・`SW`・`R`・`ZR` のビット |
| `elapsed` | 指定の時間が過ぎた後、自分の順番で1回動き、そこから測り直す | 1～65535ms、1～65535s（整数） |

- 定周期のプログラムは、ほかのプログラムが `EI(条件);` で割込みを許可するまで動きません。`DI(条件);` で禁止している間に来た周期は、何回来ても、許可した後に1回だけ動きます（CPUのマニュアルの規則です。GX Works3のCPUシミュレータでは、この1回が動いた様子がありませんでした。理由は分かっていません）。`EI` がどこにも無いときは、動かないことを画面に出します。IEC XMLで `EI`・`DI` を書けるのはSTだけです。GX3ではLD・ST・FBDに書けます。
- 実機の定周期のプログラムは、ほかのプログラムの途中に割り込みます。この試走では割り込まず、前のスキャンの後に来た周期の分を、次のスキャンの入力を取り込む前にまとめて動かします。途中で値が変わることによる不具合は見つけられません。`EI` を待っていた分は、`EI` を実行したスキャンの終わりに動きます。
- 割込みポインタ（`I`）で起動するイベントは未対応として止めます。「出力とタイマの現在値をクリアする」設定は、「クリアしない」（GX Works3の初期値）の動きだけです。
- 指定の無い定周期・イベントのプログラムがあるとき、`programs` の名前か種類がXMLと合わないときは、理由を出して止めます。
- GX3では、CPUに書き込む側の設定と画面側の設定が食い違うとき、「クリアする」の設定のとき、起動の条件のデバイスが `M`・`SM`・`B`・`D`・`W`・`SW`・`ZR` 以外のとき（保存の形が分からず、2つの設定の一致を確かめられません）、SFCのあるプロジェクトのときは、理由を出して止めます。`--tree-from` を付けて開き、中身が `END` だけと確かめた定周期・イベントのプログラムは、動かさずに飛ばします。
- 設定のJSONは、下の「CPUパラメータの一部をGX3に書き込む試作」と同じ形です。試走で使うのは `programs` と `latch_ranges` だけで、ほかの項目は使いません。GX3の試走では、保存された値を使うので、この2つを渡すと止めます。GX3の値は、下の書込みか、GX Works3の画面で変えます。
- 動きはCPUのマニュアルに合わせました。GX Works3のCPUシミュレータ（R08EN）で同じ見本を動かした結果とは、上の「許可した後の1回」のほかは一致しました。実機の値とは、まだ比べていません。

見本は [`samples/iec-periodic/build.mjs`](samples/iec-periodic/build.mjs) と [`samples/iec-periodic/settings.json`](samples/iec-periodic/settings.json) です。それをGX Works3に取り込み、同じ周期と条件を設定して全変換したのが [`samples/iec-periodic.gx3`](samples/iec-periodic.gx3)（R08EN）です。[`tools/check_iec_periodic.mjs`](tools/check_iec_periodic.mjs) が、両方を200msのスキャンで手計算した値と比べます。

## CPUパラメータの一部をGX3に書き込む試作

標準保存のGX3から、デバイス点数（M・B・D・W）、メモリの配分、ファイルレジスタ、ラッチ範囲（B・D・W）、プログラムの周期と起動の条件を読み、変えた値を別名のGX3に書き込めます。元のGX3は変えません。

```powershell
.\gx3sim.exe --show-cpu-settings .\project.gx3
.\gx3sim.exe --write-cpu-settings .\settings.json .\project.gx3 .\output.gx3
```

```json
{
  "device_points": { "D": 22528 },
  "memory_words": { "device": 102400, "label": 102400, "latch_label": 4096, "file_storage": 69632 },
  "file_register": { "file_name": "FILEREG", "words": 65536 },
  "latch_ranges": [ { "device": "D", "start": 11000, "points": 1048, "latch": 1 } ],
  "programs": { "FAST": { "fixed_scan": "10ms" } }
}
```

点数と容量は1024単位で指定し、書かなかった設定は元のままです。`latch_ranges` を書くと、B・D・Wのラッチ範囲は全部この内容に置き換わります。ZRのラッチ範囲は、全体が対象のときはファイルレジスタの容量に合わせて変わります。書込みに対応するCPUはR04CPUとR08ENCPUだけです（読取りはほかのRシリーズでもできます）。書き込んだGX3は、GX Works3で開いて設定を確かめ、全変換して保存してから使ってください。書き込んだ直後のGX3では、試走とFADBの照合を止めます。デバイス点数かメモリの配分を変えたときは、変換せずに保存しただけのGX3も止めます。ファイルレジスタ、ラッチ範囲、`programs` だけの変更は、保存すると変換の有無を見分けられません。試走が動いても、全変換が済んだ証拠にはならないので、GX Works3で確かめてください。

`programs` は、上の「定周期とイベントの設定」と同じ書き方です。IEC XMLをGX Works3に取り込むと、実行タイプの種別は入りますが、周期と条件はGX Works3の初期値になるので、それを書き換えます。書かなかったプログラムは元のままです。書き込めるのは、種別がすでに定周期かイベントで、同じ種別のまま周期か条件を変えるときだけです。次のときは理由を出して止めるので、画面で設定してください。

- 種別を変えるとき（スキャンから定周期など）
- 起動の条件のデバイスが `M`・`SM`・`B`・`D`・`W`・`SW`・`ZR` 以外のとき
- 起動の条件のデバイスの点数が分からないとき（ファイルレジスタを設定していないGX3の `ZR` など）と、点数の範囲を超えるとき
- 今の設定を読み取れないとき（「クリアする」の設定や、割込みで起動するイベントなど。`--show-cpu-settings` に理由が出ます）

書き込んだGX3は、GX Works3 1.130L（R08EN）で開いて画面の値を見て、全変換と保存をし、`CPU.PRM` がGX Works3の作るものと同じになることを確かめました。

ちょうど秒になる時間は、`1000ms` と書いても `1s` として保存します。

同じ設定をGX Works3の画面で行う手順も出せます。書込みに対応していないCPUやデバイスの設定にも使えます。

```powershell
.\gx3sim.exe --cpu-settings-guide .\settings.json .\project.gx3 .\guide.md
```

手順には、開く画面、項目の名前、設定する値、今の値、状態が並びます。画面で設定して保存したGX3でもう一度出すと、指定どおりの項目は「照合済み」になります。GX3から読み取れない項目は「画面で確認」のままです。

```powershell
.\gx3sim.exe --cpu-settings-guide .\settings.json .\saved.gx3 .\guide-after.md --before .\project.gx3
```

`--before` に設定前のGX3を渡すと、指定に無い設定が変わっていないかも比べます。全変換が「照合済み」になるのは、これを渡し、デバイス点数かメモリの配分が実際に変わり、「画面で確認」が残っていないときだけです。

## GX Works2のプロジェクトを読む試作

GX Works2の単一ファイル形式（`.gxw`）を、GX Works2なしで読み、部品（プログラムとFB）の一覧、STとラダーの本文、ラベルを出します。元のファイルは変えません。

```powershell
.\gx3sim.exe --read-gxw 設備.gxw
.\gx3sim.exe --read-gxw 設備.gxw --part ポンプ
.\gx3sim.exe --read-gxw 設備.gxw --json 設備.json
```

- 何も付けないと、部品ごとの言語（ST・ラダー）とラベルの件数、グローバルラベル・構造体の件数を出します。`--part` を付けると、その部品のラベルと本文を出します。`--json` には、読んだ内容の全部と、元のファイルのSHA-256を書きます。既にあるファイルには書きません。
- **ブロックパスワードの付いた部品は、名前と「保護されています」だけを出します。** 本文とラベルは、JSONにも入れません。パスワードを尋ねたり、調べたりもしません。保護の有無を読み取れない部品も、同じように中身を出しません。
- グローバルラベルと構造体は、どの部品にも属さないプロジェクト共通の項目なので、保護された部品があっても出します。保護された部品の本文・ローカルラベル（FBの入出力を含む）は、ここには入りません。
- ユーザ管理（開くときの利用者名とパスワード）の付いたプロジェクトは、部品の名前だけを出します。付いているかを1つに決められないときも同じか、読取りを断ります。
- 「セキュリティチェック: 有効にして保存」は、その設定で保存されたことだけを表します。改ざんが無いかの検査はしていません。
- ラダーは、命令とデバイスの一覧（命令リストの形）で出します。行間ステートメントとノートも、その場所に出します。回路図の形では出せず、試走もできません。
- 命令名は、名前の分かっているCSVをGX Works2に取り込んで保存した番号の表（[`instructions.csv`](rust/gx3sim-reader/src/gxw/instructions.csv)）で決めます。表に無い命令と、見本で確かめていないデバイスの書き方は、`?` とバイト列で出し、件数と最初の位置を「読めなかった項目」に入れます。
- ラダーの行の前の数字はステップ番号です。ラベルを使う本文は、変換でステップ数が変わるので番号を付けません。
- 16進の定数と `X`・`Y` は、GX Works2が英字の前に付ける0を付けずに `HF0F`・`XA` のように出します（GX Works2では `H0F0F`・`X0A`）。
- `U0Z1\G0`・`U0\G0Z1`・`U0Z1\G0Z2` のように、ユニット番号（`J` ではネットワーク番号）に付く添字とデバイスに付く添字を分けて出します。
- ラダーに置いたFBは、箱の形ではなく、保存されている形のまま出します。`;FB BLK START FB名(インスタンス名)` から `;FB BLK END` までの文と、その間の、入出力をつなぐ命令（`MOV nA _iVal` など）です。
- 読めない項目があると、項目の名前と位置を「読めなかった項目」に出し、ほかの項目はそのまま出します。`--part` で開いた部品に読めなかった所があると、本文の前に注意と位置を出します。知らない形を推測で補うことはしません。
- 形式の資料は公開されていないので、見本を調べて分かった形だけを読みます。STの本文・ラベル・構造体と、ラベルを使うラダーは、見本をGX Works2の画面と見比べて、同じ内容になるのを確かめました。見本に無い書き方は確かめていません。

見本 [`samples/gxw-struct-fb.gxw`](samples/gxw-struct-fb.gxw)・[`samples/gxw-labels.gxw`](samples/gxw-labels.gxw)・`samples/gxw-ladder-*.gxw` は、GX Works2で作ったプロジェクトから、読取りに使う項目だけを残したものです。GX Works2では開けません。

## GX Works2のプロジェクトを作る試作

部品（プログラムとFB）・ラベル・構造体を書いたJSONから、`.gxw` をGX Works2なしで作ります。CPUとパラメータは、**GX Works2で新規作成して保存しただけの空のプロジェクト**から受け取ります。

```powershell
.\gx3sim.exe --write-gxw 設備.json --from 空のプロジェクト.gxw 設備.gxw
```

```json
{
  "parts": [
    {
      "name": "MAIN",
      "labels": [{"name": "bRun", "data_type": "BOOL", "class": "VAR"}],
      "ladder": ["LD X0", "OUT bRun", "LD bRun", "MOV K5 gSet", "END"]
    },
    {
      "name": "SUB1",
      "labels": [{"name": "fbCount", "data_type": "FbCount", "class": "VAR"}],
      "st": "fbCount(iRun := X1);\nD200 := fbCount.oCnt + gSet;"
    },
    {
      "name": "FbCount",
      "kind": "function_block",
      "labels": [
        {"name": "iRun", "data_type": "BOOL", "class": "VAR_INPUT"},
        {"name": "oCnt", "data_type": "INT", "class": "VAR_OUTPUT"}
      ],
      "st": "IF iRun THEN\n  oCnt := oCnt + 1;\nEND_IF;"
    }
  ],
  "global_labels": [
    {
      "name": "Global1",
      "labels": [{"name": "gSet", "data_type": "INT", "class": "VAR_GLOBAL", "device": "D100"}]
    }
  ]
}
```

- **入力の形は `--read-gxw` の `--json` と同じです。** 読んだJSONを直して、そのまま渡せます。`kind` を省くとプログラムになります。ラダーの行は `"MOV K5 D0"` のような文字列でも書けます。
- **できたファイルは、まだコンパイルされていません。** GX Works2で開き、「全コンパイル」をしてから使ってください。エラーが無いかも、そこで分かります。この道具は、つづりと書き方だけを確かめ、回路として正しいかは見ません。
- 空のプロジェクトは、シンプルプロジェクトで「ラベルを使用する」にチェックを入れ、ユーザ管理とセキュリティチェックを付けずに保存したものを使います。中のプログラムとラベルは引き継がず、ほかの項目（パラメータなど）はそのまま移します。元のファイルは変えず、既にあるファイルにも書きません。
- ラベルを使わないラダーの行は、GX Works2がステップ数を数え直さないので、こちらで数えて書きます。数え方は、GX Works2 1.622が `Q04UDH` で数えた約4,700行から求めました。**同じユニバーサルモデル（`QnUD`・`QnUDH`・`QnUDE`・`QnUDEH`）のほかのCPUも同じ数え方として扱いますが、確かめたのは `Q04UDH` だけです。** それ以外のCPUでは、ラベルの無い行を断ります（デバイスをラベルに割り付けると書けます）。
- ラダーに置くFBは、`--read-gxw` が出す形（`;FB BLK START …` の文と、入出力をつなぐ命令）のまま書きます。
- 中身が伏せられた部品、「読めなかった項目」のあるJSON、知らない命令やデバイスの書き方は断ります。ファンクション（FUN）・SFC・構造化ラダー・ブロックパスワードは書けません。
- GX Works2 1.622の `Q04UDH` で、作ったラダーとSTとFBのプロジェクトを開き、全コンパイルして保存できるのを確かめました。ラダーは、GX Works2だけで作った同じプログラムと、CPU用のコードが一致しました。実機への書込みは確かめていません。

## 命令・汎用FB・汎用FUNの対応表を出す

GX Works3に付属する命令ライブラリ（`MlibDB.db`）と汎用FB・汎用FUNのライブラリ（`SlibDB.db`）にある名前を、このシミュレータの登録と突き合わせます。ライブラリはこのリポジトリと配布ZIPには入っていません。利用者のPCにあるものを指定してください。

```powershell
.\gx3sim.exe --instruction-support MlibDB.db SlibDB.db
.\gx3sim.exe --instruction-support MlibDB.db SlibDB.db --cpu 78 --json support.json
```

- `--cpu` を付けないと、ライブラリのCPU番号ごとに、種類（命令・専用命令・汎用FUN・汎用FB）別の件数を出します。付けると、そのCPUで使える名前を1行ずつ、言語と型の一覧と一緒に出します。`--json`（`--cpu` と一緒に使います）には、同じ内容を機械で読める形で新しいファイルに書きます。既にあるファイルには書きません。`SlibDB.db` は省けます。
- CPU番号はライブラリの中の番号です。CPUの型式との対応は確かめていません。番号は、そのCPUで使える名前を選ぶだけです。動く言語と型の登録は、CPUによらず同じです。
- **「仮登録」は、試走で動かせる形が1つ以上あることだけを表します。** すべての型と言語で動くことも、GX Works3や実機と同じ動きになることも表しません。どの言語のどの型が動くかは、行の右の一覧（`A16` は16ビット、`A32` は32ビット、`Ar32` は単精度実数、末尾の `s`・`u` は符号の有無など、変換後のプログラムの型の記号）で見てください。
- **「照合あり」は、`*` か `**` を付けた形だけを、見本の値で比べたことを表します。** `*` はGX Works3のCPUシミュレータ、`**` は実機です。印の無い形、別の入力の値、根拠と違うCPU、演算エラーのときの動きは確かめていません。STから呼ぶ `BMOV`・`FMOV` は、`[ ]` の中の型だけを比べました。根拠（見本のGX3、確認スクリプト、CPU、分かるときはGX Works3の版、その形を壊すと変わる比較値の番地）は、`--json` の `compared` と `records` に出ます。いまは964個の名前だけで、実機と比べた形はまだありません。
- 「未登録」の名前を使うGX3は、その場所を示して試走を止めます。
- `G.`・`GP.`・`J.`・`Z.`・`D.`・`M.` などで始まる命令を「専用命令」に数えます（`S.`・`SP.` は「命令」）。LDの名前は、`MAX` と `DMAX`、`MOV` と `MOVP` のように1つずつ区別します。
- 数えるのはGX3の試走です。PLCopen XMLをそのまま試走するときに使える書き方は、上の章を見てください。STの演算子（`+`・`AND` など）と、LDから呼ぶ汎用FUNは、この表に出ません。

[`tools/check_instruction_support.mjs`](tools/check_instruction_support.mjs) は、その場で作った小さなライブラリで、この表を確かめます。照合の根拠は [`rust/gx3sim/src/instruction_evidence.json`](rust/gx3sim/src/instruction_evidence.json) にあります。その形をわざと壊すと、見本の確認が落ちるものだけを載せています。[`tools/check_instruction_evidence.mjs`](tools/check_instruction_evidence.mjs) は、載せた形が見本のGX3に入っていることを確かめます。見本か確認スクリプトが変わると、照合をやり直すまで失敗します。

## SCADA向けの読取り割付を検証する

配布ZIPの `gx3sim.exe` で、標準GX3と同じ版のFADBまたは展開済みの `TAGMAP.csv` を照合できます。SWM・2PIDHの割付、型、CPU設定のZR容量を確認し、すべて有効な場合に読取り専用タグをJSONで返します。REALは下位ワードから2ワードを使い、両方がZRの設定範囲に収まることを確認します。

```powershell
.\gx3sim.exe --st-fb rest .\validation 8765
```

RESTは `POST /api/v1/scada/validate-bindings` に `standard` と `tagmap` の2項目を送ります。JSONでは `validation/inputs` 内のファイル名を、multipartではファイルを指定します。応答の `status` が `ready` のとき、`scada_read.instruments` からタグを取得できます。`rejected` のときは `differences` または `scada_read` の診断を確認してください。

MCPクライアントには `gx3sim.exe --st-fb mcp .\validation` を標準入出力のサーバーとして登録します。ツール `gx3_validate_scada_bindings` に同じ2項目をファイル名で指定します。

### 一般設備の外部IFを照合する

外部IF定義に信号ID、番地、型、PLCから見た方向を書きます。次の定義は付属の `samples/contact-coil.gx3` で試せます。

```json
{
  "version": 1,
  "signals": [
    { "id": "fan.start", "address": "M0", "type": "bool", "direction": "to_plc" },
    { "id": "fan.running", "address": "M1", "type": "bool", "direction": "from_plc" }
  ]
}
```

```powershell
.\gx3sim.exe --check-external-if .\samples\contact-coil.gx3 .\interface.json
```

補助ツリーが必要なら末尾に対応する圧縮GX3を指定します。RESTでは `POST /api/v1/scada/validate-external-if`、MCPでは `gx3_validate_external_if` を使います。JSONの `standard`、`definition`、任意の `compressed` に、作業フォルダーの `inputs` 内のファイル名を指定します。

型は `bool`、`int`、`dint`、`real` に対応します。LD・ST・FBDの対応する接点、コイル、代入、論理演算、加減乗算から直接番地の読み書きを照合します。LDの整数変換命令（DINT2INT など）も対象です。型を持たない16・32ビットのオペランド（例: MOV の転送元）は、`int`、`dint`・`real` として照合します。結果にはLDの回路セル、ST・FBDは変換済み命令（MIL）の位置が入ります。呼び出されるFB・FUNの内部で見つかった使用箇所には `pou_id` が入り、`callable_pous` と `calls` から本体と呼出し元を確認できます。

LD・ST・FBDのFB呼出しでは、変換済みの転送から仮引数と実引数を `calls[].ports` に出します。各転送には命令位置、宣言上の入出力区分、読み込み・書戻しの方向が入ります。ST本文と命令を照合できた呼出しには、引数名と本文中の実引数の範囲も入ります。同じFB実体を再利用しても、呼出し箇所ごとに確認できます。

LDの `CALL`・`ECALL` で引数を渡すサブルーチンは、呼ばれた側が `FX`・`FY`・`FD` を読み書きする命令を、呼出しごとに引数の番地へ結び付けて照合します。使用箇所には呼出し側の回路セルが入り、`subroutine` に呼ばれたプログラム・ポインタ、引数の番号（`FD0` なら 0）、読み書きした命令とその回路セルが入ります。`subroutine.complete` が `true` になるのは、呼ばれた側を `RET` まで読めて、そこで使う引数の番地がすべて読め、型と読み書きの向きが試走で受け付ける組合せのときだけです。サブルーチンの中の呼出しは、メインの回路から、同じ条件を満たす呼出しだけをたどって届くことも必要です（試走と同じく16段まで）。`false` の使用箇所は参考として出すだけで、それだけでは信号を確認済みにしません。呼ばれた側にFB・FUNの呼出しや、`CJ` などの飛越し、`FOR`・`NEXT`、`STOP` など引数のない制御命令があるときも `false` になります。呼ばれた側が引数を別の `CALL`・`ECALL` に渡す場合もたどります。`FCALL`・`XCALL`、呼出し先が見つからない・再帰する呼出し、桁指定やインデックス修飾の付いた引数は判定保留になります。

LD・FBDの1次元 `VAR_IN_OUT` 配列では、仮引数と実引数の宣言が一致すると、`ports[].array` に実引数ラベル、要素型、添字の下限・上限、要素数が入ります。配列要素の物理番地は別途割付の確認が必要です。

LDのBOOLピンに結線された回路は `calls[].pin_networks` に出力します。入力・出力・ENを分け、接点の極性、直列・並列の結合、コイル、実番地と回路セルを確認できます。

`D100.A` のような固定ワードビットは、同じビットの読み書きを照合できます。対応命令の `D100Z2` などの間接参照は `indirect_uses` に読み書きの位置、基準番地、インデックスレジスタを出力します。インデックスやポインタの値で変わる実効番地は判定保留になります。


定義JSONに `trial` を追加すると、静的な参照・型・範囲の判定と、同じGX3を試走した結果を同じレポートで確認できます。CLI・REST・MCPで同じ定義を使います。

```json
"trial": {
  "scans": 3,
  "scan_ms": 10,
  "inputs": ["Z2=-1"],
  "timed_inputs": ["0.01:Z2=0", "0.02:Z2=2"]
}
```

試走はゼロ初期化、演算エラーで停止、1～16スキャンです。各信号の `runtime` に、確定したスキャンで観測した動的アクセスの番地・型・読取り／書込み・件数が入ります。試走でアクセスがなかった信号は未観測となり、試走停止、記録上限、一括転送などで番地解決だけが記録された場合や、アクセスした範囲を特定できない場合は確認保留になります。静的な割付判定と `read_only_tags` は従来の条件で決まります。

ローカル試走で `--trace-addresses` を指定すると、各スキャンで実際に解決したデバイス番地を1行ずつJSONで出力します。Zレジスタの値、読み書きの区分、実効番地、実行中のブロックを確認できます。解決結果はそのスキャンの観測値として扱います。1スキャンの記録は4,096件までで、超えた件数は `omitted` に入ります。

SCAN-MONITORでは試走を一時停止し、**スキャン履歴** の **実効番地を記録して1回送り** を押します。選んだ1スキャンで解決した番地とZレジスタの値を表示し、次のスキャンに進むと表示をクリアします。番地を解決できないときは、対象オペランドとエラーを表示します。スキャンが途中で停止した場合も、その試行の記録を確認できます。

**実行ブロック** 列から、そのブロックに属する回路シートを開けます。ラダーの行を照合できる場合は、**記録段へ** で該当段を強調表示します。FB・FC内部でアクセスした場合、実行ブロックには呼出し元を表示し、対応するラダーがあれば記録を取ったシートの段を開きます。FBD・STの実行シートを特定できた場合は、そのシートへ直接移動できます。

GX3の保存STにある `D100Z2` のような直接デバイスのインデックス修飾は、基準番地・Zレジスタ・型が保存MILと一致したときに読み込みます。試走時に実際にアクセスした番地は、スキャン履歴の実効番地に表示されます。

```powershell
.\gx3sim.exe trial.gx3 --trace-addresses --scans 2 --scan-ms 10 --set Z2=-1 --set-at 0.01:Z2=2
```

`from_plc` として確認できた信号は `read_only_tags` に出力します。PLCの入力をSCADAが監視するだけの信号は、`to_plc` に `monitor: true` を指定すると、確認できたときに `read_only_tags` に出力します。`from_plc` や `maintenance` との併用はエラーです。予備や保守用途は `maintenance: true` を指定します。未対応命令、配列の物理番地、間接番地などに使用箇所があり得る信号は判定保留になります。この照合は静的な回路調査です。実際のスキャンでの通過、CPU・ユニット容量、Hubへの登録は別途確認してください。

### 出力ごとの原因を論理式で出す

指定したビット出力ごとに、それを書く回路と、ON になる条件・保持の条件・解除の条件を、入力だけの論理式で出します。試験台本で「どの入力を入れればこの出力が入るか」を回路を読まずに確かめるためのものです。

```powershell
.\gx3sim.exe --cause-table .\samples\contact-coil.gx3 M1
.\gx3sim.exe --cause-table 標準.gx3 --tree-from 圧縮.gx3 --json cause.json Y20 M100 B10
```

標準出力に人が読む短い表を、`--json` を付けると同じ内容を機械用のJSONに書きます。LDの命令列（接点・`MPS`/`MRD`/`MPP`・`ANB`/`ORB`・`INV`・`MC`/`MCR`・出力）を、実行器と同じ順に値ではなく式で評価します。式は `!X1 & X2 & M3 | X4` のように表します（`!` は否定、`&` が `|` より強い）。

- `OUT` の条件に自分の接点が入る自己保持は、`(入る | 自分 & 保持) & 共通の直列` の形に分けて `start`・`hold`・`common` に出し、解除の条件 `reset` は保持の条件の否定です。分けられない形なら元の式を `start` に出し、`self_hold_factored` を `false` にします。
- `SET`/`RST` で書く出力は、`SET` の条件を `start`、`RST` の条件を `reset` に出します。
- 中間のビットデバイス（`M`・`L`・内部の `B`・接点として読む `Y` など）は、書く回路が `OUT` 1 つで保持がなければ展開し、展開前の条件を `expanded` に残します。ただし展開するのは、その `OUT` が読む回路より前（同じスキャンで先）に実行されるときだけです。読んだ後で書く場合は前回スキャンの値なので、`M0[前回]`（木では `{"var": "M0", "previous_scan": true}`）として葉に残し、`previous_scan` に書く回路と一緒に出します。`MC` の接点（`MC N0 M100` の `M100`）も、`MC` の時点の条件で書く `OUT` として扱います。
- 自己保持や `SET`/`RST` で保持する中間デバイスは展開せず、「保持する中間信号」（`latches`）として、それ自身の入る・保持・解除の条件を別の項目に出します。
- タイマ・カウンタの接点は葉として残し、コイルの条件と設定値（`K`、単位 ms）を `timers` に出します。
- 書く回路が見つからないデバイス（`X`、リンクで受信する `B`/`W` など）は入力として出します。解析していない部分が書いていないと言える場合だけ `inputs`（確定）に、そうでなければ `unconfirmed_inputs`（未確認）に出します。ST・FBD・SFC・PLCopen の本体、止めた回路、定周期・イベント実行のプログラムが 1 つでもあれば、どの領域も書かれうるので、書く回路のないデバイスはすべて未確認です。待機プログラムは、サブルーチン呼出しで本体の回路が読み込まれていれば普通に解析し、どこからも呼ばれず `PSCAN` でも起動されないなら書かないものとして `incomplete` に `programs_not_run` と出すだけにします（起動されうるのに本体がなければ `standby_program_not_analysed` で全域が未確認）。初期実行のプログラムの回路は、毎スキャン動く回路と同じ形で出し、`incomplete` に `initial_programs_as_scan` と出します。中身のある定周期・イベントのプログラムの回路も同じで、`triggered_programs_as_scan` と出します。書く先を 1 つに決められない書込み（間接指定・インデックス修飾など）は、その命令のオペランドの領域（`K4M0Z1` なら `M`、`@D0` なら全域）だけを未確認にし、`hidden_writes` に件数と最初の場所を出します。書く範囲は型から決めます。32 ビット・実数は 2 ワード、倍精度は 4 ワード、桁指定 `K4M0` は `M0` から 16 ビット、`BMOV`・`FMOV`・`FROM` などは個数が定数ならその分です。範囲の 2 つ目以降のデバイスやそのビット（`DMOV` で書く `D10` に対する `D11.0`）は入力にしません（`range_written`）。幅が分からない書込み（文字列、個数が定数でないブロック転送など）はその領域を未確認にします（`width_unknown`）。オペランドの役割が分かる命令は、書くオペランドだけを見ます。`TO` はユニットのバッファメモリに書くので CPU のデバイスを書きません。サブルーチンの `FY`・`FD` への書込みは、呼出し側の同じ番号の引数に書かれたものとします（`subroutine_argument`）。役割の分からない命令は最後のオペランドを書く先とします。ワードを書く命令があれば、そのワードのビット（`D10.3`）は入力にしません（`word_written`）。未確認の入力ごとの理由は JSON の `unconfirmed_reasons` に出し、表では同じ理由の入力をまとめて 1 行に出します。入る・保持の条件に否定で現れる信号は `blocking` に出します。
- 比較命令は 1 つの原子 `[D10 > K0]` として残します。ただし、毎スキャン無条件の `MOV` の後に条件付きの定数 `MOV` が続くだけの選択用ワード（書く `MOV` が 4 つまで）は、比較をその `MOV` の条件に置き換え、`resolved_comparisons` に記録します。
- 遡れないものは `unresolved` に理由付きで出します。理由は、立上り・立下り（`edge`）、比較（`comparison`）、間接指定・インデックス修飾（`indirect`・`indexed`）、FB の内部（`fb_internal`）、FB・関数の出力（`fb_output`）、`MOV` などの命令が書く（`written_by_instruction`）、パルス出力（`pulse_output`）、同じデバイスへの複数の `OUT`（`multiple_out`）、循環（`cycle`）などです。
- 指定した出力に、ワード書込み・ビット書込み・範囲書込みのどれかが重なるとき（`D10.3` に対する `MOV K0 D10` など）は、`start`・`hold`・`reset` は番地が同じ書込みだけの条件で、決まった条件ではありません。重なる書込みを `overlapping_writes` に出し、`settled` を `false` にして、表に「重なる書込み」の行を付けます。
- 各出力の `settled` は、式が分かっている信号だけで決まるかどうかです。重なる書込みがあるとき、または式の葉に、値を式で言えないもの（`overlapping_writes`・`written_by_instruction`・`fb_output`・`multiple_out`・`word_written`・`bit_written`・`range_written`・間接やインデックスの指定・打ち切りなど）が残るときは `false` にして、理由を `unsettled_reasons` に並べ、表に「決まらない理由:」の行を付けます。比較・立上り立下り・前回スキャンの値・タイマ・カウンタ・入力は、式の中でそのまま扱えるので `true` のままです。
- ST・FBD・SFC で書くデバイスと、`CJ`・サブルーチン呼出しの条件は解析しません。解析しなかった部分は `incomplete` に出します。ジャンプ（`CJ`・`SCJ`・`JMP`・`GOEND`）、サブルーチンの呼出し（`CALL` など）と境界（`FEND`・`RET` など）、繰返し（`FOR`・`NEXT`・`BREAK`）は、1 つずつ種類と場所（`{"kind": "jump", "place": "MAIN/BLOCK 回路3 CJ"}`）を出します。これらは書く回路を隠さないので、入力の確定・未確認には影響しません。

JSONは `{"version":1, "incomplete":[…], "hidden_writes":[…], "resolved_comparisons":[…], "outputs":[…]}` です。各出力には `device`、`mode`（`out`・`self_hold`・`set_reset`・`timer`・`input`・`other`）、`writers`（プログラム・ブロック・ブロック内の回路の順番・命令・展開前の条件）、`start`・`hold`・`common`・`reset`、`expanded`、`latches`、`timers`、`inputs`、`unconfirmed_inputs`、`unconfirmed_reasons`、`previous_scan`、`blocking`、`unresolved` が入ります。式は `{"text": "X1 & !X2", "tree": {"and": [{"var": "X1"}, {"not": {"var": "X2"}}]}}` の形です。

### 1号と2号の回路を比べる

同じ設備が2系列あるプロジェクトで、1号の回路と、それを写した2号の回路を1命令ずつ比べ、片方だけ相手の号機の信号を使っている所などを一覧にします。

```powershell
.\gx3sim.exe --compare-units 標準.gx3 --tree-from 圧縮.gx3 --json compare.json
.\gx3sim.exe --compare-units 標準.gx3 --tree-from 圧縮.gx3 --settings units.json
```

どの回路が対かは、プログラム名・ブロック名の号機（`1号`／`2号`、`No.1`／`No.2`、末尾の `_1`／`_2`）で決め、命令の並びの半分以上が合うことを確かめます。決められない回路は「対を決められない回路」に理由付きで出します。

信号名の `1`・`2` が号機の番号かどうか、番地が号機でいくつずれるかは決め打ちせず、対の回路全体の多数決で決めます。手本の数が足りない所は「要確認」にします。

| 分類（JSON の `category`） | 内容 |
| --- | --- |
| 号機の取り違えの候補（`mixup`） | 相手の号機の信号・番地を使っている |
| 番地の並びが近くと合わない（`order`） | 近くの番地と、号機によるずれ方が違う。番地の誤りのほか、機器を並べる順が違うだけのこともある |
| 片側だけにある回路（`missing`） | 相手の号機の信号もどこかで使われているのに、その回路だけにない |
| 要確認（`review`） | 信号・定数・命令（接点のつなぎ方、立上りなどの実行の条件、データの型を含む）が違う、手本が少ない、号機を見分けられない信号が片側だけにある |
| 命令の順番が違う回路（`sequence`） | 同じ命令が両方にあるが、回路の中の順番が違う。後から書いた値が残るような所では結果が変わる。順番が逆になった両側の命令を、回路ごとに 1 件にまとめる |
| 片側だけの機器（`one_unit`） | 相手の号機の信号がどの回路にもない。機器の数の違いと考えられる |

一覧は候補で、誤りかどうかは人が決めます。次のことは分かりません。

- 両方の号機に同じ誤りがあるもの。
- LD・FBD 以外（ST・SFC）の回路と、実行しないプログラム。あれば最後に注意を出します。
- 別のプログラムにあるローカルラベルの名前の違いと、一時的な値・ローカルラベルだけの命令が片側にあること、一時的な値と特殊リレーだけの命令の順番の違い（命令の数は JSON の `pairs` の `steps` で比べられます）。

人が確かめた答えは設定に残すと、次から同じものを出しません。`version` のほかは省けます。

```json
{
  "version": 1,
  "pairs": [[{"program": "SEQ_A", "block": "START"}, {"program": "SEQ_B", "block": "START"}]],
  "separate": [{"program": "COMMON", "block": "PUMP_1"}],
  "one_unit_only": ["CRANE"],
  "shared": ["PLANT.ESTOP", "D2050..D2060"],
  "accepted": ["0123456789ab"]
}
```

- `pairs`: 名前や並びからは対と分からない回路の対（1号、2号の順）。
- `separate`: 号機の回路ではないもの。比べません。
- `one_unit_only`: 片方の号機だけにある機器。名前にこの文字を含む信号のある、片側だけの回路を出しません。
- `shared`: 両方の号機で共用する信号・番地。
- `accepted`: 確かめて問題のなかった項目の番号（一覧の `[ ]` の中、JSON の `id`）。その項目に含まれる命令が変わるか、同じ違いが別の箇所に増えると番号も変わり、また出ます。

### デバイスコメントと回路を照らす

GX Works3 で付けたデバイスコメントと、そのデバイスを使う回路を照らし、合わない所を一覧にします。

```powershell
.\gx3sim.exe --check-comments 標準.gx3 --tree-from 圧縮.gx3 --json comments.json
```

| 分類（JSON の `category`） | 内容 |
| --- | --- |
| 読むのに、書く回路もコメントも無い番地（`no_source`） | 番地の誤りか、説明の付け忘れ。画面や他の機器が書く設定値のこともある |
| 同上の、入力・リンクの番地（`no_source_external`） | `X`・`B`・`W`。入力ユニットや相手の局が書く可能性がある |
| 対の片方だけ書く回路が無い（`one_unit_unwritten`） | 1号と2号の回路で対になる番地のうち、片方だけ書く回路がある |
| 予備・使用禁止なのに使っている（`reserved_used`） | コメントが「予備」「予約」「使用禁止」「未使用」。「予備ポンプ」のような機器の名前は除く |
| コメントの号機と回路の号機が違う（`unit_mismatch`） | 「1号…」のデバイスを、名前が2号の回路で使っている。共通の設定値を両方で使うなど、正しいこともある |
| 対になる番地なのにコメントの意味が違う（`pair_comments_differ`） | 回路かコメントのどちらかが違う。号機・空白・飾りの記号の違いと、3 か所以上で同じように違う書き出しは除く（数は `pairs_worded_differently`） |

1号と2号の対は、[1号と2号の回路を比べる](#1号と2号の回路を比べる) と同じ方法で決めます。号機の分かれていないプロジェクトでは、号機に関わる分類は 0 件になります。

どれも人が見るための一覧で、誤りの判定ではありません。次の点に注意してください。

- 読み書きの向きが分からない命令と、ST・SFC・ファンクション・FB の本体に出てくるデバイスは、「書くかもしれない」と扱い、書く回路が無いとは言いません。その分、見落とすことがあります。ファンクション・FB の本体の使い方は、予備・号機の警告の対象にもなりません。
- インデックス付きの書込みや、長さの分からない書込みの先 1,024 点にある番地は、`doubt` を付けて「要確認」と出します。間接指定（`@`）の書き先は追いません。
- コメントはあるが書く回路が無い番地は、画面などから書く設定値が多いので警告にせず、JSON の `described_without_writer` に一覧を入れます。
- 変数（ラベル）は、デバイスに割り付けたものだけを見ます。バッファメモリ・ポインタ・ローカルデバイスのコメントは照らさず、件数を `comments.unread` に出します。

### 配列の範囲を出る添字を探す

外から来る値が、範囲を制限されないまま配列の添字に届く所を、試走せずに見つけます。画面の設定値を「何回前の値を読むか」に使う遅れの回路で、設定値が配列より大きいと範囲の外を読む、といった問題が対象です。

```powershell
.\gx3sim.exe --check-index-range 標準.gx3 --tree-from 圧縮.gx3 --json index-range.json
```

値の取りうる範囲を、転送・四則演算・`LIMIT`・`MIN`・`MAX`・`SEL`・`MOD`・型の変換、ST の `IF`・`CASE`・`FOR`、ラダーの比較接点、FBD の `FOR`〜`NEXT`、FB とファンクションの引数を通して追います。添字が配列の範囲を出うる所を、その原因になる信号と一緒に出します。比較や代入で絞った範囲は、同じデバイスを別の名前（割り付けたラベル・まとめ転送・ワードの中のビット）で書いた所や、ほかの FB・ファンクションを呼んだ所から先では使いません。書く点数が分からない命令は、書込み先から後ろのデバイスをすべて「追えない値」とみなします。

| 分類（JSON の `category`） | 内容 |
| --- | --- |
| 外から来る値が、制限されずに届く（`outside_value`） | プロジェクトの中に書く回路の無いデバイス・グローバルラベルが原因。画面・他局・入力ユニットなどが書く |
| 回路の中の値だけで範囲を出る（`computed_value`） | 定数や計算の結果だけで範囲を出ることがある |
| 追えない値が届く（`untracked_value`） | まとめ転送などで書かれる値、増え続ける値、書く所の見つからない変数。範囲を出るかは分からない |

どれも人が見るための一覧で、誤りの判定ではありません。相手の局の回路や画面の側で範囲を制限していれば、実際には起きません。次の点に注意してください。

- 値の範囲だけを追い、値どうしの関係は見ません。`A` が大きいときは `B` が必ず小さい、といった決まりで守っている所も挙がります。
- 配列は、要素を区別せずに 1 つの値として扱います。時計の読出し（`DATERD`）で得た「時」を添字に使う所は、「追えない値」に挙がります。
- 同じ FB の別々のインスタンスも、まとめて 1 つとして扱います。どの呼出しが原因かは、原因の信号と読む場所で見分けます。
- どの回路も書かない値は、最初の値（初期値やラッチの値）を見ずに「何でもありうる」とします。書く回路のある値は、書く前の最初の値（0 など）を考えに入れません。
- 見るのは配列の添字だけです。インデックス修飾のデバイス（`D100Z0`）が目的の範囲を出るか、`BMOV` などの点数が配列より多いかは調べません。インデックス修飾や間接指定で書く先は、元の番地だけを「追えない書込み」とします。インデックス修飾や間接指定で読んだ値を添字に使う所は、「追えない値」に挙がります。
- SFC と、読めなかった ST は調べず、名前を最後に出します。配列の範囲か添字の値が分からない所も、数えずに別の一覧にします。

### ブロックごとの調査票を作る

初めて見るプロジェクトの回路を人や AI が読むときの材料を、ブロック・FB・ファンクションごとに 1 枚の Markdown にまとめます。

```powershell
.\gx3sim.exe --block-sheets 標準.gx3 --tree-from 圧縮.gx3 --out 調査票
.\gx3sim.exe --block-sheets 標準.gx3 --tree-from 圧縮.gx3 --out 調査票 --block ポンプ
```

1 枚に入るもの:

- **回路:** ラダーと FBD を、実行順の式にしたもの（`OUT Y0  ⟵ X0 & !X1`、`AND(IN1:=…, IN2:=…)`）。FBD に埋め込んだ ST は、その場所に文のまま入れます。32 ビットなど 2 点以上を扱うところは `D10〜D11 := D0〜D1` のように範囲で書きます。
- **読む信号・書く信号:** 番地、ラベル名、デバイスコメントと、その信号を書く（読む）ほかの回路の式。書く回路や読む回路が無ければ、そう書きます。
- **片方だけの変数:** 読むのに書く所が無い変数と、書くのに読む所が無い変数。
- **候補:** `--compare-units` と `--check-comments` が、そのブロックで見つけたもの。号機の分かれていないプロジェクトでも、ほかの欄は同じように出ます。

`index.md` に、全部の調査票と候補の数の一覧を書きます。`--out` には、空のフォルダか、まだ無いフォルダを指定します。前の調査票が混ざらないように、ファイルのあるフォルダには書きません。

調査票は読むための材料で、誤りの判定ではありません。ST・SFC のブロックの本文は載せません（FBD に埋め込んだ ST は載せます）。`--block` は書き出す枚数を絞るだけで、選ばなかった回路の名前や式も「書く所」「読む所」に引用されます。情報を伏せる機能ではありません。プロジェクトのコメントやラベル名がそのまま入るので、外のサービスに渡すときは注意してください。

### 試験台本の下書きを作る

人が承認した入力の分類に、決まった試験の型を当てはめて、試験台本の下書き（段階・操作・期待値・その根拠）を作ります。期待値は、型の意図と、上の「出力ごとの原因」の事実（`--cause-table` と同じ解析）から機械的に決めます。アプリは意味を推し量りません。意味は分類のファイルからだけ取り、型の意図と回路の事実が食い違うところは期待値にせず、問いにします。

```powershell
.\gx3sim.exe --scenario-draft 標準.gx3 --tree-from 圧縮.gx3 --classification classification.json --json scenario.json
```

標準出力に段階・問い・触れない入力の短い一覧を、`--json` を付けると全体を機械用のJSONに書きます。

分類（`classification.json`、version 2）は次の形です。知らない項目・分類・役はエラーにします。

```json
{ "version": 2,
  "inputs": {
    "X10": {"category": "control_box", "role": "start", "circuit": "fanA", "normal": false},
    "X11": {"category": "control_box", "role": "stop", "circuit": "fanA", "normal": true},
    "X12": {"category": "control_box", "role": "central_select", "circuit": "fanA", "normal": false},
    "B100": {"category": "remote", "role": "start", "circuit": "fanA", "normal": false},
    "B101": {"category": "remote", "role": "stop", "circuit": "fanA", "normal": true},
    "X1F": {"category": "control_box", "role": "reset", "normal": false},
    "X20": {"category": "alarm_contact", "normal": false, "comment": "過熱"},
    "X30": {"category": "breaker", "normal": true},
    "X15": {"category": "answer", "circuit": "fanA"} },
  "circuits": { "fanA": {"command": "Y20", "answer": "X15", "status": ["B200"]} },
  "observe": ["B201", "B210"] }
```

- `inputs` は試験から書く入力です。`category` は `answer`（アンサー）・`control_box`（現場の操作箱）・`remote`（遠隔、リンクで受ける信号）・`alarm_contact`（警報接点）・`breaker`（遮断器）・`unit_status`（ユニットの状態）・`other` のどれかです。`role`（`control_box`・`remote`・`other` だけ）は `start`・`stop`・`central_select`・`reset`・`bypass`・`lamp_test`・`other` のどれかです。`normal` はふだんの値（NC・正常でON なら `true`）で、アンサー以外は必須です。アンサーは `circuit` が必須で、試験中は回路の指令に従います（故障の段階を除く）。`comment` は表示用です。
- `circuits` は回路ごとの指令（`command`）・アンサー（`answer`）・状態のビット（`status`）です。`observe` は SCADA が見る出力（警報・状態のビット）です。番地の配列ならすべて警報（`alarm`）として扱い、`{"B201": "status", "B210": "alarm"}` のように番地から役（`alarm`・`status`・`heartbeat`）への対応でも書けます。型の意図（「接点が異常なら入る」など）を当てるのは `alarm` だけで、`status`（中央選択中の表示など）は事実の値だけを期待し、`not_latched`・`intent_mismatch` の問いにしません。`heartbeat` は、ON と OFF を自分で繰り返す生存信号です。ある瞬間の値では正しいか決まらないので、期待値・段階・問いに使わず、台本の `heartbeats` に並べます。繰り返していることは、台本を流す側が試験全体で確かめてください。回路の `command`・`status` と同じ番地は `heartbeat` にできません。
- 番地は読めること、`inputs` は回路が書かないこと、指令・状態・監視出力は回路が書くことを確かめ、合わなければエラーにします。解析できない部分が書くかもしれない入力（`--cause-table` の未確認の入力）は、試験から書かず、段階も作らずに問いにします。

型は次の 5 つで、この順に段階を並べます。

1. 初期状態: 全入力をふだんの値にし、指令は OFF、監視出力は原因の式をふだんの値で評価した値を期待します。起動直後の保持はすべて OFF とします（シミュレータの初期値）。タイマは待たず、タイマの途中の値に従う出力は期待しません。値が決まらないもの（比較・未確認の入力など）は期待せず、根拠に書きます。

   値を決めてよいのは、台本が決める値（確認済みの分類された入力を初期状態と操作で置いた値、回路と故障で決まるアンサー）と、原因の表がたたみ込む定数（SM400・SM401）だけです。分類にない入力とシステムの番地（SM・SD・SB・SW。SM403 や時計のリレーなど、たたみ込まれる定数を除く）は値が決まらないものとして評価し、それに従う期待は作りません。システムの番地は分類の `inputs` に書けず（アンサーも同じ）、書くとエラーになります（「SM403 はシステムの番地なので、試験の入力に分類できません」）。
2. 運転回路（回路ごと）: 現場起動・現場停止。中央選択があれば、選択を入れる → 現場起動が無視される（事実で無視されるときだけ。入るなら問い）→ 遠隔起動・遠隔停止 → 選択を戻す。停止の向きは事実で確かめます。現場起動（遠隔停止なら中央選択にして遠隔起動）で入れたあと停止をふだんでない値にして指令が切れれば正しく、切れない、またはふだんの値では入らず逆にすると入るときだけ問い（`stop_polarity`）にします。停止が指令の条件に現れなければ問い（`stop_not_found`）です。
3. 警報接点（`alarm_contact`・`breaker`・`unit_status` ごと）: その入力が原因に入る監視出力を探し、なければ問い「どの監視出力にも効かない」にして触れない入力に入れます。運転許可に入る接点なら先に回路を起動し、異常にする → 警報が入り指令が切れる → 接点を戻す → 保持すれば残る（保持しなければ情報の問い）→ 保持中は起動できない → 保持の解除の条件にある `reset` 役の入力で復帰 → 消える → 再び起動・停止。解除の条件に `reset` 役の入力がなければ問いにし、その接点の段階は最後に回します（解除できない保持が後の段階を狂わせないため）。
4. バイパス（`role` が `bypass` の入力ごと）: その入力の回路（`circuit`、または指令の原因に入る回路）を起動し、バイパスにする → 戻す → 停止。バイパスにしたとき、バイパスを読み警報接点を読まない `alarm` の監視出力は初期状態から変わることを意図し、指令（アンサー・状態も）と、ほかの監視出力は事実の値を期待します（事実で運転が続くなら指令 ON）。
5. アンサー故障（アンサーのある回路ごと）: 起動時にアンサーOFF固着 → 復帰 → 停止時にアンサーON固着 → 復帰。

台本（`scenario.json`）は `{"version":1, "stages":[…], "questions":[…], "uncovered":[…], "system_devices":[…], "heartbeats":[…]}` です。

- 段階は `id`（`s01`…）、`label`、`template`（`initial`・`run_circuit`・`alarm_contact`・`bypass`・`answer_fault`）、`actions`、`settle_ms`、`expect`（番地 → 期待値）、`basis`（使った事実）です。操作は `{"set": {"X20": true}}`（その値にして置く）、`{"pulse": {"X10": true}}`（ふだんでない値にし、次のスキャンで戻す）、`{"fault": {"action": "fan_stuck_off", "feedback": "X15"}}`（`fan_stuck_off`・`fan_stuck_on`・`fan_recover`）です。
- `expect` には、型が意図する回路の指令・アンサー・状態のうち事実と合うものと、操作で変わる・操作した入力を読む監視出力の事実の値を入れます。`settle_ms` は、その段階で値が変わる期待の出力について、原因の道にあり、その段階で入る（コイルの条件が成り立って時間が来る）タイマの設定値の和の最大（タイマの単位はプロジェクトの設定、なければ 100 ms）に、余裕 100 ms（数スキャン分）を足したものです。待つのは 60 秒（60000 ms）までのタイマだけで、それより長いタイマは下書きの中では終わらないものとし、動いている間は値が決まらないので、それに従う出力はその段階で期待せず、情報の問い `long_timer`（タイマ・設定値・従う出力、タイマごとに 1 回）にします。設定値が定数でないタイマ（`timer_preset_unknown`）も、コイルが入っている間は終わったかどうかが決まらないので、それに従う出力は期待しません（コイルが切れていれば接点は OFF と決まります）。
- 問いは `kind`・`devices`・`text`・`facts` です。`kind` は `intent_mismatch`（型の意図と事実が違う）・`stop_polarity`・`stop_not_found`・`local_not_blocked`・`missing_role`・`no_effect`・`not_latched`（情報）・`no_reset`・`unconfirmed_input`・`unclassified_input`（分類にない入力は試験では動かさず、値は決まらないものとして扱う。システムの番地は除く）・`unsettled_output`（原因が決まらない出力は期待しない）・`timer_preset_unknown`・`long_timer`（情報）です。
- `uncovered` は、どの段階も触れない確認済みの入力と、その理由です。
- `system_devices` は、原因が読むシステムの番地（SM・SD・SB・SW）の一覧（`device`、`note` は「シミュレータの値のまま。期待値の計算では値を決めない」）です。試験から書かず、問いにもしません。
- `heartbeats` は、`observe` で `heartbeat` にした出力の一覧（`device`、`note`）です。なければ空の配列です。

この下書きは提案です。期待値は型の意図と回路の事実から作るので、回路が間違っていても事実どおりの期待値になります。「そう動くべきか」は人と AI が確かめ、問いに答えてから台本を承認してください。

## Linuxで画面なしで動かす

CIやコンテナで、外部アプリとの結合試験の相手として使う場合の手順です。画面とWebViewは使わず、REST APIとSLMPだけで操作します。Ubuntu 24.04 x64で確認しています。

必要なライブラリを入れて、シミュレータをビルドします。Rustは1.100.0を使います。

```sh
sudo apt-get install libxml2-dev libsqlite3-dev
cargo build --locked --manifest-path rust/Cargo.toml --release -p gx3sim
```

実行するだけなら、`libxml2` と `libsqlite3` の実行時ライブラリがあれば動きます。ビルド済みのファイルは、[Actions → Linux CI](https://github.com/tyaro/gx3-scan-monitor/actions/workflows/linux.yml) の成功した実行の **Artifacts → gx3sim-linux-x64** からも取得できます。

`--assets` を付けずに起動すると、画面を配信せずにREST APIだけを受け付けます。`--slmp` で、SLMP（3E・4Eのバイナリ）の受け口を開きます。

```sh
rust/target/release/gx3sim --monitor samples/contact-coil.gx3 --watch M0 --watch M1 --scan-ms 200 --slmp 5000 --slmp-write M0
```

- 起動すると、標準出力に `SCAN-monitor http://127.0.0.1:<ポート>` を1行出します。RESTのポートは、`--listen` で決めない限り毎回変わるので、この行から読み取ります。
- SLMPのアドレスは `GET /api/v1/projects/{id}` の `slmp_address` でも確認できます。`--slmp 0` にすると空いているポートを使います。
- 指定しなければ、RESTもSLMPも `127.0.0.1` だけで受け付けます。
- RESTの `POST` には、`Origin` ヘッダーに接続先のURL（例: `http://127.0.0.1:<ポート>`）を付けます。
- SLMPで書き込めるのは `--slmp-write` で指定した範囲だけです。範囲の外への書込みはエラーで断ります。`--slmp-write ZR0-ZR19999` のように「先頭-末尾」で、同じ種類のワードデバイスの連続範囲（最大1048576ワード）をまとめて許可できます。
- 1要求で読み書きできるのはワード単位で960ワードまでです。離れた番地をまとめて読むランダム読出し（0403）は、ワードとダブルワードを合わせて、サブコマンド0002で96点、0000で192点までです。超えたときと0点のときは、終了コード `C054` で断ります。模擬するのはiQ-RのCPUなので、`ZR` もほかのデバイスと同じ1点です（ハイパフォーマンスモデルQCPUでは2点と数えますが、その上限は確かめられません）。離れた番地にまとめて書くランダム書込み（1402）は、ワード単位では「ワードの点数×12＋ダブルワードの点数×14」が、サブコマンド0002で960、0000で1920までです。ビット単位では、0003で94点、0001で188点までです。超えたときと0点のときは、ワード単位は `C054`、ビット単位は `C053` で断り、1点も書きません（0点のときのコードは資料に無いので仮です）。大きな範囲は要求を重ねて扱います。速さの目安として、ZRの20000ワードを960ワードずつ（21要求）1つの接続で順に扱った場合、GitHub ActionsのLinux・Windowsの実行環境で、書込みが約7〜12 ms、それを反映するENDが約2〜3 ms、読出しが約2〜5 msでした（5回の中央値。[`tools/check_slmp_zr_bulk.mjs`](tools/check_slmp_zr_bulk.mjs) をCIで毎回実行しています）。
- SLMPのクライアントは複数つなげます（接続ごとに受け付けます）。書込みはどの接続からでも届いた順に受け付け、次のEND処理でその順に反映します。同じ番地への書込みが同じENDに重なったときは、あとに受け付けたほうが残ります。読出しには、まだENDで反映していない書込みも重ねて見えます。[`tools/check_slmp_two_clients.mjs`](tools/check_slmp_two_clients.mjs) で、2つのクライアントがそれぞれの範囲を書き、同じ範囲を読む形をCIで確かめています。
- `--slmp-reply-after-end` を付けると、書込みの応答を、その書込みを反映したEND処理の後に返します（実機のCPUと同じ順序です）。応答を受け取った後の読出しには、書いた値が反映済みの値として見えます。一時停止中は次の1回送りまで応答を返しません。付けないときは、書込みを受け付けた時点ですぐに応答します。書いた直後に結果のリレー（例: 時計合わせのSM210）を待たずに読み直すクライアントには、この指定を使います。[`tools/check_slmp_reply_after_end.mjs`](tools/check_slmp_reply_after_end.mjs) でCIで確かめています。
- 開いた直後は一時停止しています。`POST /api/v1/runs/1/commands` の `step` で1スキャンずつ進めます。SLMPで書いた値は次の1回送りのEND処理で反映されるので、回路が読むのはその次のスキャンからです。
- 終了するときは `POST /api/v1/shutdown` を送ります。

### 複数局のうち1局だけ電源を入れ直す

`--multi 設定.json` の試走で、1局の電源を切って入れ直せます。ほかの局は止まりません。設定の `stations` では、入れ直す局の `initial` に `latch` か `latch+labels` を指定します（ラッチ範囲を読むため）。

```sh
# 試走の時刻で決める（停電と復電の時刻、ms）
gx3sim --multi 設定.json --fast --until-ms 10000 --station-restart 局1:3000:5000
# 動かしながら、標準入力に1行ずつ書いて頼む
gx3sim --multi 設定.json --commands
restart 局1 2000
```

- `restart 局 [停電ms]` は、停電の長さを省くとすぐに入れ直します。`--station-restart` は何度でも指定できます。`--commands` は `--fast` と同時には使えません。同じ局の `--station-outage` と時間が重なる入れ直しは断ります。
- 残るのは、CPU再起動と同じラッチ範囲のデバイス、`L`、停電保持のラベルと、PLCの時計です。時計は停電の間も進みます。スキャン番号は0に戻り、`timed_inputs` の秒は復電した最初のスキャンから数え直します。
- 復電の時刻以降で、その局のもとの周期に合う最初の時刻にスキャンを始めます。
- 停電の間と、復電した最初のスキャンが終わるまでは、リンクを送りも受けもしません。ほかの局には、最後に受けた値が残ります。リンクの状態は、次の「局の停止とリンクの状態」のとおりです。
- その間のSLMPは、接続はできますが、要求を送ると応答せずに切ります。反映を待っていた書込みは捨てます。
- 入れ直す局のプログラムを組み立て直す間は、試走の全体が少し待ち、その後で実時間に追いつきます。
- 標準出力に `POWER 局 OFF <停電の時刻ns> <最初のスキャンの時刻ns>` と、最初のスキャンが終わったときに `POWER 局 ON <時刻ns>` を出します。`--commands` の行が間違っているときは、標準エラーに理由を出して試走を続けます。

### 局の停止とリンクの状態

`--multi 設定.json --commands` では、局を止めて、あとで続きから動かすこともできます。

```
stop 局1
resume 局1
```

- 止めた局は、スキャンもリンクの送信もしません。デバイスの値と時計は止めたときのままで、`resume` の後、もとの周期に合う次の時刻から続けます。SLMPには、止めている間も止めたときの値で応答します。
- 決まった時刻に止めるときは `--station-outage 局:開始ms:復帰ms` を使います。その予定が残っている局は `stop` できません。
- `--station-restart` の時刻に、その局が `stop` や `restart` で止まっていたときは、その入れ直しだけをやめ、標準エラーに理由を出して試走を続けます。
- 標準出力に `STATION 局 STOP <時刻ns>`・`STATION 局 RESUME <時刻ns>` を出します。

ほかの局が止まったことを回路で見るときは、設定の `networks` に `members`（局番）を書きます。書いた局の `SB`・`SW` に、リンクの状態が入ります。

```json
{ "number": 1, "cycle_ms": 100, "routes": [],
  "members": [{ "station": "局1", "number": 1 }, { "station": "局2", "number": 2, "sb": "SB200", "sw": "SW200" }] }
```

| デバイス | 入る値 |
|---|---|
| `SW40`・`SW42` | 自局のネットワーク番号・局番 |
| `SB47`・`SB49` | 自局のバトンパス・データリンクの異常（1 が異常） |
| `SBA0`・`SBB0` | 異常な局がある（バトンパス・データリンク） |
| `SWA0`〜`SWA7`・`SWB0`〜`SWB7` | 局ごとの異常。局番1が `SWA0`・`SWB0` のビット0 |

- `sb`・`sw` は、ユニットの `SB0`・`SW0` を写す先頭のデバイスです。省くと `SB0`・`SW0` です。例の `routes` は省略しています（1つ以上要ります）。
- 異常になるのは、`stop`・`--station-outage`・電源の入れ直しで止まっている局です。戻った局は、最初のスキャンが終わった後のリンクの周期で正常になります。バトンパスとデータリンクは、いつも一緒に変わります。
- 状態は、リンクの周期（`cycle_ms`）ごとに決まり、次のスキャンで回路から見えます。**止まってから戻るまでにリンクの周期が一度も来なければ、異常はどの局にも出ません。** 実機で異常が分かるまでの時間とは違います。最初のスキャンではどれもまだ0です。
- 止まっている間にリンクの周期が来た局では、戻ってから次のリンクの周期まで、自局が異常（`SB47`・`SB49` が1）で、ほかの局の状態は止まる前のままです。電源を入れ直した局の最初のスキャンでは、どれも0です。
- `members` に書かない局は、止まっても異常に数えません。`members` を書いた局では、上の表のデバイスにほかから書いた値は、次のスキャンで置き換わります。
- 上の表のほかの `SB`・`SW`（異常の原因の番号、各局のCPUの状態など）は変わりません。`--auto-links` で復元した経路には、まだ対応していません。
- 意味は、三菱電機のCC-Link IEコントローラネットワークのマニュアル（QJ71GP21-SX）に合わせた、試走のための仮の仕様です。局番とビットの対応を含めて、iQ-Rのマニュアルや実機とは比べていません。

### PLCの時計をPLCの回路で合わせる

CPUの時計は仮想時間で進みます。電源を入れた時点は 2026年11月26日（木）12:00:00 で、スキャンごとにスキャン時間（`--scan-ms`）だけ進みます。一時停止中は止まり、1回送りでは1スキャン分だけ進み、状態ファイルから再開すると保存した時刻から続きます。CPU再起動と、SLMPのリモートRESET・リモートRUN（クリアあり）では、最後のENDの時計から続きます（最初のスキャンはその時刻を読み、電源を切っていた時間は進めません）。画面の「リセット」は試走を初めからやり直すので、12:00:00 に戻ります。回路の `DATERD`・`DATEWR` はこの時計を読み書きします。

ST では `DATERD(EN, d);` に対応しています。`d` は要素が 7 つ以上ある 1 次元の INT か WORD の配列ラベル（例 `ARRAY[0..6] OF INT`）で、EN が TRUE のスキャンごとに、配列の先頭 7 要素（`ARRAY[0..6]` なら `d[0]`〜`d[6]`、`ARRAY[1..8]` なら `d[1]`〜`d[7]`）へ年・月・日・時・分・秒・曜日を入れます。8 番目以降の要素は書きません。LD・FBD の `DATERD` と同じ時計を読むので、SM213 が OFF でも今の時刻になり、SLMP で SD210〜SD216 と SM210 を書いて時計を合わせた後はその時刻になります。ST の `DATEWR`、配列の要素や番地（`D3010` など）を `d` に書く形、ファンクションの中の `DATERD` には未対応で、その回路は理由を出して止まります。

PCからPLCの時計を合わせるときは、時計の扱いをPLCの回路に任せ、PCは依頼の値と合図を書いて結果を読むだけにします。付属の [`samples/plc-clock-handshake.gx3`](samples/plc-clock-handshake.gx3) は次の3つの回路を持つ見本です。

| 回路 | 役割 |
| --- | --- |
| `SM400` → `DATERD D3010` | 毎スキャン、時計をD3010〜D3016（年・月・日・時・分・秒・曜日）に入れる |
| `M1000` → `DATEWRP D3000` | M1000が立ち上がったスキャンで1回だけ、D3000〜D3006の値で時計を合わせる |
| `M1000` → `OUT M1001` | 時計を合わせたスキャンからM1001（完了）をONにする |

PC側の手順は次のとおりです。

1. D3000〜D3006に合わせたい時刻（年4桁・月・日・時・分・秒・曜日 0=日曜）を書く。
2. M1000をONにする。
3. M1001がONになるまで読む。
4. M1000をOFFにする（M1001もOFFに戻る）。
5. 時計はD3010〜D3016から読む。

```powershell
.\gx3sim.exe --monitor .\samples\plc-clock-handshake.gx3 --slmp 5000 --slmp-write D3000-D3006 --slmp-write M1000
```

PC側は、暦にある日付と、日付に合う曜日を書きます。見本の回路は値を確かめません。範囲外の値を `DATEWR` に渡すと演算エラーになり、試走はそこで止まります。[`tools/check_plc_clock_handshake.mjs`](tools/check_plc_clock_handshake.mjs) で、1回送りと連続運転の両方でこの手順をCIで確かめています。

### PLCの時計を特殊リレーで直に合わせる（比べる元）

PCがSD210〜SD216・SM210・SM213を直に扱う方式も、実機と比べるために試せます。iQ-Rのマニュアルに合わせ、END処理で次のように扱います。SLMPで書いた値を反映したENDでも同じ処理をするので、SM210を書いた要求のENDの後に読めば結果が分かります。

- **SM210（時計データ設定要求）がON**: SD210〜SD216（年4桁・月・日・時・分・秒・曜日、BIN）の値を時計に設定し、SM210をOFFに戻します。受け付けたときはSM211をOFF、断ったときはSM211（時計データエラー）をONにします。
- **SM213（時計データ読出し要求）がON**: そのENDの時計の値をSD210〜SD216に入れます。ONの間はENDのたびに入れます。OFFの間、SD210〜SD216は書いた値のままです（時計の値にはなりません）。
- 同じENDでSM210とSM213がどちらもONのときは、設定を先にし、新しい時計の値をSD210〜SD216に入れます。

SLMPで時計を合わせるには、`--slmp-write SD210-SD216 --slmp-write SM210` で書込みを許可します（SM213をSLMPで切り替えるなら `--slmp-write SM213` も）。[`tools/check_slmp_plc_clock.mjs`](tools/check_slmp_plc_clock.mjs) で、この手順をCIで確かめています。

banto-industrial の H-1〜H-5、H3-1〜H3-3 は、次のように扱います。R08ENCPU で測った点は、どれもこの扱いと同じでした（2026年12月。H-1 と、Q についての H-3 は測っていません）。

| 点 | このシミュレータ |
| --- | --- |
| H-1: STOP中の時計合わせ | 扱いません（時計の処理はEND処理で行うので、スキャンしていない間は処理しません）。実機では測っていません |
| H-2: 成功でSM211がOFFに戻るか | 戻ります（R08で同じ） |
| H-3: QでSM210が自動でOFFに戻るか | iQ-Rの扱い（自動でOFF。R08で同じ）だけです。Qの扱いは選べません |
| H-5・H3-3: SM213がONのとき、書いたSD210〜SD216が時計の値で上書きされるか | 上書きします。SD210〜SD216を書いてからSM210を書くまでの間にENDがあると、書いた値はそのENDで時計の値に戻り、SM210は「成功」しても時計は変わりません。同じENDで反映された場合は、書いた値で設定します。R08でも、書いた値は0.2秒のうちに時計の値に戻り、SM210は成功しても時計は変わりませんでした |
| H3-1: SM213がOFFのときSD210以降は時計の値か | 時計の値になりません（R08で同じ。書いた値がそのまま残ります） |
| H3-2: SM213がONの間、ENDのたびに読み出すか | 読み出します（R08で同じ。OFFにすると最後の値のまま止まります） |

ほかに、実機と違う点があります。2月30日のような暦にない日付や、日付と合わない曜日は断ってSM211をONにします。R08では、どちらも受け付けてSM211はOFFのままでした。暦にない日付（2027年2月30日）はそのまま時計の値になって進み、曜日は書いた値がそのまま時計の曜日になりました。時計を合わせるときは正しい日時を書くので、このシミュレータでは断る扱いのままにしています。年は1980〜2079年で、範囲外（1979年・2080年・13月）はR08と同じく断ってSM211をONにします。

banto-hub（v0.3.0-alpha.8）のネイティブ版ドライバは、SM210・SM211を読む → SD210〜SD216を書く → SM210をON → 100ミリ秒待ってSM210・SM211を読む（3回まで）、の順で時計を合わせます。このシミュレータでは、`--slmp-reply-after-end` を付けて試してください。

| SM213 | `--slmp-reply-after-end` あり（実機と同じ順序） | なし |
| --- | --- | --- |
| OFF | 合います | 合います |
| ON | **hubは「成功」と判定しますが、時計は変わりません**（H-5） | 合うことがあります。SD210〜SD216とSM210が同じENDで反映されるためで、実機の問題を見逃します |

付けると、書込みのたびにENDを待つので、SD210〜SD216とSM210は必ず別々のENDで反映され、SM213がONならその間に書いた値が時計の値で上書きされます。[`tools/check_slmp_plc_clock_hub.mjs`](tools/check_slmp_plc_clock_hub.mjs) で、ネイティブ版と同じ要求（4Eフレーム、iQ-Rのデバイス指定）を同じ間隔で送り、タイミングで結果が変わる「SM213がON・オプションなし」を除く3つの場合をCIで確かめています。

R08ENCPUの実機（RUN、2026年12月17日）でも、同じドライバで合わせて同じ結果でした。SM213がONのままでは5回とも「成功」と判定されて時計は変わらず、OFFなら2回とも合いました（[実機の記録](https://github.com/tyaro/banto-industrial/blob/756fe179387b040d9d972052c98827e8888a74bd/docs/testing/real-machine-clock-2026-12.md)）。同じENDの中での設定と読出しの順、STOP中、SM211がONで残っているとき、Qは、実機では確かめていません。

凍結したWasm版のドライバは、SM210をONにした後、待たずに読みます。そのため、このオプションを付けないと、SM210がONのまま3回読み終えて失敗と判定することがあります。

### SLMPでラベルを読み書きする

GX3とIEC XMLのグローバルラベルを、SLMPのラベル指定で読み書きできます（ラベル一括読出し 041C、ラベル一括書込み 141B、サブコマンド0000、略称指定なし）。

- 名前は `STORE[1].ID`・`STORE[1].ARR[2]`・`WVAL` のように、グローバルラベル、構造体のメンバー、1次元配列の要素（添字は定数）で指定します。構造体の配列の要素が持つ1次元配列のメンバー（`STORE[1].ARR[2]`）も指定できます。大文字と小文字は区別しません。それ以外の形の構造体メンバーの配列（配列でない構造体のメンバーの配列、構造体の配列のメンバーなど）と、文字列などスカラーでない型は扱いません。
- 読み書きできるのは、GX Works3のグローバルラベルで「外部機器からのアクセス」にチェックを付けたラベルだけです。それ以外の要求は次の終了コードで断ります。これらはR08ENCPUの実機で確かめた終了コードに合わせています（041Cと141Bの両方）。
  - `0x40C0`: ないラベル、およびチェックのないラベル。
  - `0x40C1`: 添字が範囲外（`BANTO_ARR[4].vInt`で`BANTO_ARR`が0..3、など）。
  - `0x40CE`: 構造体や配列の全体（`BANTO_ARR[0]`、`BANTO_ARR`）。末端のメンバーだけを指定できます。
  - `0x4030`: 1つの要求に複数の名前があり、ないラベル（またはチェックのないラベル）が混ざるとき、要求全体を断ります。範囲外の添字が混ざれば `0x40C1`、全体の指定が混ざれば `0x40CE` で、複数の名前でもそれぞれのコードのままです（実機で確かめた結果）。種類の違う失敗が1つの要求に混ざったときの優先順位は実機で確かめていないため、gx3simは要求の順で最初に失敗した名前で決めます。
  - `0x40CB`: 141Bのデータ長がラベルの型と合わないとき（INTに4バイト、0バイト、STRING(10)に4バイトなど）。正しい項目が混ざっていても要求全体を断ります。
  - 添字の書き方はゆるく、`STORE[ 1 ].ID`や`STORE[01].ID`は`STORE[1].ID`として扱います。名前の大文字小文字は区別しません。
- IEC XMLでは、`VariableExternalDeviceAccess` の `isAccess` が `true` のラベルだけを読み書きできます（GX Works3の「外部機器からのアクセス」と同じ印です）。終了コードと書込みの許可もGX3と同じです。型は `BOOL`・`INT`・`WORD`・`DINT`・`REAL` で、GX3では扱わない形の構造体メンバーの配列も指定できます（GX Works3・実機とは比べていません）。定数のラベルは扱いません。名前はGX3と同じく、英字の大文字・小文字だけを区別しません。日本語や全角の英字は、宣言したつづりのまま指定します。見本は [`samples/iec-slmp-labels/build.mjs`](samples/iec-slmp-labels/build.mjs) です。
- 読出しは、最後のEND処理の値を返します（まだENDで反映していない書込みも重ねて見えます）。ENDを待たずに応答します。
- 監視モードでの書込みは `--slmp-label-write ラベル名` で許可したラベルだけです（繰り返し指定できます）。指定したラベルの下もすべて許可します（`--slmp-label-write STORE` で `STORE[1].ID` も、`STORE[1]` でそのメンバーも書けます）。許可の外のラベルを含む要求は、`--slmp-write` の範囲外と同じ終了コード（`0xC056`）で全体を断ります。データ長がラベルの型と合わないときは `0x40CB` で断ります。どちらも何も書きません。`--monitor` を使わない `--slmp` 試走では、デバイスと同じく、外部アクセスを許したラベルはすべて書けます。
- 書込みはデバイスの書込みと同じ順番で受け付け、次のEND処理で反映します。`--slmp-reply-after-end` を付けると、反映したENDの後に応答します。
- デバイスを割り付けたラベル（GX Works3でラベルにデバイスを指定したもの）は、そのデバイスを読み書きします。ただし、シミュレータが値を決めるリレー（SM400など）を割り付けたラベルは読出しだけで、書込みを含む要求は `0xC056` で全体を断り、何も書きません。ほかのSM・SD（時計のSM210・SD210なども）は、ラベル名で許可すれば書けます。`--slmp-write` で指定できる番地の制限は、ラベルの書込みには掛かりません。回路がデバイス名で書いた値もラベル名で読めます。ラベルの書込みは、そのデバイスに掛けた試走入力も解放します。割付けで扱える型とデバイスは、BOOL（X・Y・M・L・F・V・B・SB・SM）と、WORD・INT（1ワード）、DWORD・DINT・REAL（2ワード）、LREAL（4ワード）（D・W・R・ZR・SW・SD）です。2ワード以上の値は、同じ型でデバイスを指定したときと同じく、割り付けたデバイスから下位ワードを先に連続して置きます。Zへの割付け、ワードのビット指定（D0.1など）の割付け、配列の割付け（Dに手動で割り付けたWORD・INTの1次元配列を除く）は、デバイスとは別のラベルとして扱います。

```sh
rust/target/release/gx3sim --monitor samples/structure-array-members.gx3 --slmp 5000 --slmp-label-write STORE[0]
```

[`tools/check_slmp_labels.mjs`](tools/check_slmp_labels.mjs) で、hubと同じ要求（4Eフレーム）を送ってCIで確かめています。デバイスを割り付けたラベルは、見本 `samples/label-device-alias.gx3`（GX Works3で作成）で、構造体メンバーの配列は見本 `samples/struct-member-arrays.gx3` で確かめています。同じラベルと値のIEC XMLにも、同じ要求を送って同じ応答になることを確かめます。

### 別のコンテナ・ホストから接続する

hubやLEAPSを別のコンテナで動かす場合は、受け付けるアドレスを `IPアドレス:ポート` で指定します。

```sh
rust/target/release/gx3sim --monitor plant.gx3 --listen 0.0.0.0:8080 --allow-host gx3sim --slmp 0.0.0.0:5000 --slmp-write ZR0:E
```

- `--listen` はRESTの、`--slmp` はSLMPの受け口です。`0.0.0.0` はすべてのネットワークで受け付けます。ポートだけを書くと、これまでどおり `127.0.0.1` で受け付けます。ホスト名は書けません。
- RESTは、DNSリバインディング対策のため、リクエストの `Host` ヘッダーを確かめます。受け付けるのは、`--listen` に書いたアドレス、`0.0.0.0` やループバックで受け付けたときの `127.0.0.1`・`localhost`、そして `--allow-host` で指定したホスト名（例: Docker Composeのサービス名）です。いずれもポートまで一致する必要があります。`--allow-host` は16個まで指定できます。
- `POST` の `Origin` ヘッダーには、`Host` と同じ名前のURL（例: `http://gx3sim:8080`）を付けます。
- REST・SLMPには認証がありません。`127.0.0.1` 以外で受け付けると、標準エラーに注意を出します。信頼できるネットワークの中だけで使い、ポートをインターネットに公開しないでください。

### 台本で入力を予約して流す

「END n（または仮想時刻 t）に、この入力へこの値を書く」を並べて予約し、1回送りでも連続運転でもその通りに流せます。書ける入力は `--manual-input` で指定したもの（X・M・B・SB・SM・D・W・ZR・SW）です。SM・SBは、自己診断エラー（SM1）・バッテリ低下（SM52）・リンクの異常（SB49など）のように、試走では起きない状態を途中で作るために使えます。書いた値は次に書くまで残ります。時計のSM210〜SM213と、シミュレータが値を決めるSM400〜SM413は指定できません。4096 点まで指定できます。`--slmp-write` も 4096 件までで、`ZR0-ZR10239` のような範囲は、ワード数によらず 1 件と数えます。リンクで受け取るW・Bも、単局のまま外から与えられます。

```sh
curl -X PUT http://127.0.0.1:<ポート>/api/v1/runs/1/scenario \
  -H 'Origin: http://127.0.0.1:<ポート>' -H 'Content-Type: application/json' \
  -d '{"generation": 0, "pause_after_last": true, "steps": [
        {"end": 10, "inputs": [{"name": "W100", "value": 1}, {"name": "B20", "value": true}]},
        {"time_ns": 5000000000, "inputs": [{"name": "B20", "value": false}]}]}'
```

- `generation` には `GET /api/v1/runs/1` の `generation` を指定します。
- 入力の名前は、`GET /api/v1/runs/1` の `manual_inputs` に出る名前（`--manual-input` を大文字にしたもの。型の指定 `:S` などを含む）と同じにします。
- 各手順には `end`（そのENDのスキャンで入力を読む）か `time_ns`（その仮想時刻以降の最初のEND）のどちらか一方を書きます。手順はENDの順に並べ、同じENDの入力は1つの手順にまとめます。まだ実行していないENDだけを指定できます。
- 予約した手順の入力は、`reserve` で同じENDに予約した入力より優先します。
- 流すときは、`POST /api/v1/runs/1/commands` の `run`（連続運転）か `step`（1回送り）を使い、止めるときは `pause` を使います。`pause_after_last` を `true` にすると、最後の手順を反映したENDで一時停止します。
- `GET /api/v1/runs/1/scenario` で、各手順を反映したEND（`applied_end`）と仮想時刻（`applied_time_ns`）、`done` を確認できます。`GET /api/v1/runs/1` の `scenario` にも、手順の数・反映済みの数・次のENDを載せます。
- `DELETE /api/v1/runs/1/scenario`（本文 `{"generation": …}`）で取り消します。リセット・再起動・状態ファイルの読込みでも取り消されます。状態ファイルには保存しません。
- 手順は4096件、入力は合わせて65536件までです。

起動、RESTでの1回送り、SLMPでの書込み・読出し、`--listen` での別アドレスからの接続、台本、終了までの流れは [`tools/check_headless_slmp.mjs`](tools/check_headless_slmp.mjs) にまとめてあり、Linux CIで毎回実行しています。

## 配布用ZIPの作成

GitHubの [Actions → Windows CI](https://github.com/tyaro/gx3-scan-monitor/actions/workflows/windows.yml) で **Run workflow** を実行します。成功した実行の **Artifacts → scan-monitor-windows-x64** に配布用ZIPとSHA-256ファイルが入ります。 `v<バージョン>` タグをプッシュした場合も同じビルドが走り、タグとデスクトップ版のバージョンを照合します。

CIではWindows x64用のリリースビルドを作り、ZIPを展開してデスクトップ版を起動します。付属の合成GX3で1回送りと状態保存を行い、別プロセスで再起動してスキャン番号・仮想時刻・監視値を照合してから成果物を保存します。
