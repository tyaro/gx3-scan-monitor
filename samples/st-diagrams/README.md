# STからラダー・FBDを生成する試験

短いST本文から、元のST、生成したLD、生成したFBDを同時に試走できるPLCopen XMLを作る。例はBOOLの運転許可、符号付きINT加算、条件がOFFのときの値の保持、IF／ELSE、複数文・ELSIF・入れ子の分岐を含む。現在の生成試作ではM・Dデバイスを使う。比較ではLD/FBDの出力先に別のオフセットを足し、3経路に同じ入力を与える。

WindowsでRustホストをビルドしたあと、次のコマンドで4ケースを比較できる。

```powershell
pwsh -File tools/check_st_diagrams.ps1 -Simulator rust/target/release/gx3sim.exe
```

各ケースは `input.st`、期待する `generated.xml`、GX Works3 1.130LでR08ENCPU向けに全変換した合成プロジェクトの読戻し用 `converted.gx3`、入力・期待値の `case.json` からなる。毎回XMLを再生成してハッシュを確認し、直接試走とGX3読戻しの結果を8スキャン×9点で照合する。実PLCとの接続は不要。

公開フィクスチャは読戻し試験用。標準GX3から編集履歴、変換進捗ログ、保存メモリ、デバイスコメント等を除いた。 `companion.gx3` は補助ツリーの照合に必要な設定とツリーだけを持つ試験データ。GX Works3で編集・全変換する場合は手元の対応する標準・圧縮GX3の組を使う。

手元のSTを試走する例。

```powershell
./gx3sim.exe --generate-st-diagrams input.st trial.xml 10 20
./gx3sim.exe trial.xml --scans 1
```
