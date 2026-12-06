# GX3シミュレータとSCAN-MONITOR

Windowsデスクトップ版のSCAN-MONITORで、GX Works3のGX3プロジェクトをPC上で試走し、回路やデバイス値を確認できます。実PLCは不要です。

## 起動する

1. [GitHub Releases](https://github.com/tyaro/gx3-scan-monitor/releases/latest) から **SCAN-MONITOR-Windows-x64.zip** をダウンロードし、ZIP全体を展開します。
2. 展開先の `SCAN-monitor.exe` を起動します。初回は単局試走のウィンドウが開きます。`gx3sim.exe`、DLL、`ui` フォルダーは同じ場所に置きます。

Windows x64とMicrosoft Edge WebView2 Runtimeを使います。アプリの起動にRust、Node.js、Pythonは不要です。WebView2 Runtimeが入っていない場合は、MicrosoftのEvergreen Runtimeを導入してください。[WebView2 Runtimeの入手先](https://developer.microsoft.com/microsoft-edge/webview2/#download-section)

## GX3を開く

1. **プロジェクト → 原本を開く** で、**標準 GX3** に対象ファイルを指定します。補助ツリーが必要なプロジェクトでは、同じプロジェクトの圧縮保存ファイルも **対応する圧縮 GX3（任意）** に指定します。
2. スキャン周期と初期化方式を選びます。監視したい番地があれば **監視点（任意）** に入力します。複数の番地はカンマまたは空白で区切ります。
3. **この原本を開く** を押します。プロジェクトツリーから回路を開き、監視点の値を **モニタ** で確認します。

手元にGX3がない場合は、ZIPに入っている [`samples/contact-coil.gx3`](samples/contact-coil.gx3) を開きます。補助ツリーは不要です。監視点に `M0, M1` を指定すると、1回送りの結果を確認できます。このサンプルはシミュレータの読込み試験用です。

![単局試走の初期画面。GX3と試走条件を入力でき、設備シミュレーション欄は折りたたまれている](docs/images/windows-open-gx3.jpg)

## 試走と状態の保存

- 普段は **連続運転** で監視します。気になる動きを見つけたら **一時停止** し、**1回送り** で1スキャンずつ回路と監視値を確認します。
- 途中から続けたいときは、1スキャン以上実行して一時停止し、**プロジェクト → 状態ファイル → 状態ファイルを保存** で `.gx3state` を保存します。
- 再開するときは、同じ標準GX3と補助ツリー、スキャン周期、初期化方式など、保存時と同じ設定で開き、**保存した状態から再開** で `.gx3state` を選びます。

![合成GX3の試走画面。上部に最新スキャンと仮想時刻、中央に回路、下部にM0とM1、左に保存と再開ボタンがある](docs/images/windows-scan-and-state.jpg)

## 設備応答を模擬する

設備を模擬するときは、回路画面の **設備シミュレーション** メニューからモデルを選び、信号を割り付けて設定を保存します。

保存した設定を適用するには、**プロジェクト → 原本を開く → 設備シミュレーション（任意）** の **設備設定ファイル** からJSONを1件選び、GX3と一緒に開きます。v0.1.0で保存した送風機・バルブの設定も使えます。設定を適用した試走を再開するときは、同じ設備設定も指定してください。

![GX3を開く画面で設備シミュレーションを展開すると、共通の設備設定ファイル欄が表示される](docs/images/windows-equipment-settings.jpg)

## 主な機能

| 機能 | 使い方 |
| --- | --- |
| 回路・デバイス監視 | 読み込めるラダー、FBD、STのシートをプロジェクトツリーから開きます。番地の値は **モニタ** や **デバイスモニタ** で確認します。 |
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
