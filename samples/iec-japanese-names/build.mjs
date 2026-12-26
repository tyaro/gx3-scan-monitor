// 構造体・メンバー・ラベル・定数・FB・プログラムに日本語の名前を使う IEC 61131-10 XML を作る。gx3sim でそのまま試走できる。
// 使い方: node samples/iec-japanese-names/build.mjs 出力.xml [プログラム名...]
// 結果は D100〜D106 と M100・M101 に残す。
import { writeProject } from '../st-import-xml.mjs';

const struct = [
  { name: '位置データ', members: [['横', 'INT'], ['縦_2', 'INT']] },
  { name: '部品データ', members: [['番号', 'INT'], ['在席', 'BOOL'], ['履歴', 'ARRAY[0..2] OF INT'], ['位置', '位置データ']] },
];
const globals = [{ name: 'G_DEVICE', vars: [['合計値', 'INT', '', 'D100'], ['カウンタ', 'INT'], ['ﾊﾝｶｸ', 'INT', '', 'D106']] }];
const functionBlocks = [{
  name: '加算ブロック', inputs: [['値A', 'INT'], ['値B', 'INT']], outputs: [['結果', 'INT']], inouts: [['台帳', '部品データ']],
  text: '結果 := 値A + 値B;\n台帳.履歴[2] := 結果;',
}];
const programs = {
  搬送処理: {
    locals: [['部品', 'ARRAY[0..3] OF 部品データ'], ['i番目', 'INT'], ['加算', '加算ブロック'], ['ラベルＡ', 'INT']],
    constants: [['最大数', 'INT', '3']],
    text: `(* 日本語のコメント *)
カウンタ := カウンタ + 1; // 行末のコメント
FOR i番目 := 0 TO 最大数 DO
    部品[i番目].番号 := i番目 * 10;
END_FOR;
部品[1].在席 := TRUE;
部品[2] := 部品[1];
部品[2].位置.縦_2 := 7;
ラベルＡ := 部品[最大数].番号 + 部品[2].位置.縦_2;
加算(台帳 := 部品[2], 値a := ラベルＡ, 値B := 5, 結果 => 合計値);
D101 := 部品[2].履歴[2];
D102 := 部品[2].番号;
D103 := ラベルＡ;
D104 := カウンタ;
CASE 部品[1].番号 OF
    10: D105 := 1;
ELSE
    D105 := 2;
END_CASE;
ﾊﾝｶｸ := 部品[2].番号 MOD 最大数;
M100 := 部品[2].在席 AND NOT 部品[0].在席;
M101 := 部品[1].番号.3;`,
  },
};
writeProject({ name: 'IecJapaneseNames', resource: 'MAIN', struct, globals, functionBlocks, programs });
