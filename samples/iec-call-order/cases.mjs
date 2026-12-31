// samples/st-function-forms の値（GX Works3 の CPU シミュレータ）のうち、IEC XML の試走で書ける形。
import { readFileSync } from 'node:fs';

const { cases: measured } = JSON.parse(readFileSync(new URL('../st-function-forms/expected.json', import.meta.url), 'utf8'));
// 未対応の関数・文・型
const unsupported = /\b(MAX|MIN|LIMIT|SEL|WHILE|REPEAT|FN_DEV|FN_TYPES|FN_TEXT|FN_IDX|fbM|fbS)\b/;
// 終わりの値・添字・計算した添字の代入先に呼出しがある形と、比べた値からは順が分からない OR
const refused = ['FOR vnI := FN_BUMP(1)', 'vaN[D100 - 10] := ', 'vaN[FN_BUMP(1)', 'IF (D100 = 10) OR (FN_BUMP(1)', 'vaN[vnA]);'];
// 出力引数は、順に並べる形を XML の試走で読めないので、名前を書く
const pins = { FN_OUT: ['nA', 'nB', 'nSum', 'nDiff'], FN_OUTDEV: ['nA', 'nO'], FN_OUTALL: ['nA', 'nO'], FN_INNER: ['nA', 'nO'], FN_KEEP: ['nA', 'nO'] };

/** `FN_OUT(7, 2, nS, nT)` を `FN_OUT(nA := 7, nB := 2, nSum => nS, nDiff => nT)` にする。 */
function named(text) {
  const call = /\b(FN_OUT|FN_OUTDEV|FN_OUTALL|FN_INNER|FN_KEEP)\(/g;
  let result = '', from = 0;
  for (let match; (match = call.exec(text));) {
    const args = [''];
    let at = call.lastIndex, depth = 0;
    for (; depth || text[at] !== ')'; at += 1) {
      if (text[at] === ',' && !depth) args.push('');
      else {
        depth += { '(': 1, '[': 1, ')': -1, ']': -1 }[text[at]] ?? 0;
        args[args.length - 1] += text[at];
      }
    }
    const given = args.map((arg, i) => {
      if (/:=|=>/.test(arg)) return arg.trim();
      const pin = pins[match[1]][i];
      return `${pin} ${/^n[AB]$/.test(pin) ? ':=' : '=>'} ${named(arg.trim())}`;
    });
    result += `${text.slice(from, match.index)}${match[1]}(${given.join(', ')})`;
    from = call.lastIndex = at + 1;
  }
  return result + text.slice(from);
}

export const cases = measured
  .filter(({ statements }) => !unsupported.test(statements) && !refused.some((part) => statements.includes(part)))
  .map(({ statements, values }, i) => ({
    source: statements,
    text: named(statements),
    first: 300 + 4 * i,
    values,
  }));

// 配列の要素・構造体のメンバー・ワードのビット・Z で修飾したデバイス・符号の反転・条件のつなぎ方・FB の入力。
// 値は GX Works3 1.130 の CPU シミュレータ（R08EN）で読んだ nR、nS、D100、gaN[1]
export const operands = JSON.parse(readFileSync(new URL('operands.json', import.meta.url), 'utf8'))
  .map(({ statements, values }, i) => ({ source: statements, text: named(statements), first: 600 + 4 * i, values }));
