# GX3シミュレータとSCAN-MONITOR

Windowsデスクトップ版のSCAN-MONITORで、GX Works3のGX3プロジェクトをPC上で試走し、回路やデバイス値を確認できます。実PLCは不要です。

## 起動する

Windows x64用のアプリ一式を同じフォルダーに展開し、`SCAN-monitor.exe` を起動します。`gx3sim.exe`、DLL、`ui` フォルダーも同じ場所に置きます。初回起動では単局試走のウィンドウが開きます。

現在は実行ファイルを配布していません。ソースからアプリ一式を作る手順はこのページの末尾にあります。

## GX3を開く

1. **プロジェクト → 原本を開く** で、**標準 GX3** に対象ファイルを指定します。補助ツリーが必要なプロジェクトでは、同じプロジェクトの圧縮保存ファイルも **対応する圧縮 GX3（任意）** に指定します。
2. スキャン周期と初期化方式を選びます。監視したい番地があれば **監視点（任意）** に入力します。複数の番地はカンマまたは空白で区切ります。
3. **この原本を開く** を押します。プロジェクトツリーから回路を開き、監視点の値を **モニタ** で確認します。

手元にGX3がない場合は、[合成サンプル `contact-coil.gx3`](samples/contact-coil.gx3) を保存して開けます。補助ツリーは不要です。監視点に `M0, M1` を指定すると、1回送りの結果を確認できます。このサンプルはシミュレータの読込み試験用です。

## 試走と状態の保存

- 普段は **連続運転** で監視します。気になる動きを見つけたら **一時停止** し、**1回送り** で1スキャンずつ回路と監視値を確認します。
- 途中から続けたいときは、1スキャン以上実行して一時停止し、**プロジェクト → 状態ファイル → 状態ファイルを保存** で `.gx3state` を保存します。
- 再開するときは、同じ標準GX3と補助ツリー、スキャン周期、初期化方式など、保存時と同じ設定で開き、**保存した状態から再開** で `.gx3state` を選びます。

<details>
<summary>ソースからWindowsデスクトップ版を作る</summary>

RustのWindows MSVCツールチェーン、Node.js、pnpmを用意します。Windows x64版の `xml2.lib`、`sqlite3.lib`、`libxml2.dll`、`sqlite3.dll` を `rust/target/native` に用意し、リポジトリのルートから次を実行します。

```powershell
pnpm.cmd --dir apps/scan-monitor install --frozen-lockfile
pwsh -File tools/build_scan_monitor_windows.ps1
```

生成された `rust/target/scan-monitor-windows/SCAN-monitor.exe` を起動します。

</details>
