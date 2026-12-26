// ワードのビットに割り付けた BOOL のラベル・構造体のメンバーと、同じ番地に割り付けたメンバーの見本。
// GX Works3 に取り込む IEC 61131-10 の XML を書く。使い方: node build.mjs [出力.xml]
import { writeProject } from '../st-import-xml.mjs';

const struct = [{ name: 'STAT', members: [['Whole', 'WORD'], ['Run', 'BOOL'], ['Trip', 'BOOL'], ['Level', 'INT'], ['Twin', 'INT']] }];

writeProject({
  name: 'WordBits',
  resource: 'MAIN',
  struct,
  globals: [{ name: 'G_BITS', vars: [
    // Level と Twin は同じ番地
    ['UnitA', 'STAT', '', { Whole: 'D10', Run: 'D10.0', Trip: 'D10.F', Level: 'D11', Twin: 'D11' }],
    ['UnitB', 'STAT', '', { Whole: 'W1F', Run: 'W1F.5', Trip: 'W1F.A', Level: 'D12', Twin: 'D13' }],
    // UnitA を写すと、Whole が書いたビットを Run と Trip が後から書く
    ['UnitC', 'STAT', '', { Whole: 'D15', Run: 'D15.2', Trip: 'D15.1', Level: 'D16', Twin: 'D17' }],
    ['Flag', 'BOOL', '', 'D14.3'],
  ] }],
  programs: {
    // ラベルで書いてデバイスで読み、デバイスで書いてラベルで読む
    BITS: `UnitA.Whole := H100;
UnitA.Run := TRUE;
UnitA.Trip := TRUE;
D20 := D10;
D10 := H4;
IF UnitA.Run THEN D21 := 1; ELSE D21 := 2; END_IF;
D10.F := TRUE;
IF UnitA.Trip THEN D22 := 1; ELSE D22 := 2; END_IF;`,
    PLACES: `UnitB.Whole := H0;
UnitB.Run := TRUE;
UnitB.Trip := UnitB.Run;
D23 := W1F;
UnitB.Run := FALSE;
D24 := W1F;
UnitA.Level := 7;
UnitA.Twin := UnitA.Level + 1;
D25 := UnitA.Level;
D14 := H0;
Flag := TRUE;
D26 := D14;`,
    COPY: `UnitC := UnitA;`,
  },
});
