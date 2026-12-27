// Arrays of structures with device addresses: the start and the distance of the words and of the bits, arrays in
// arrays, and BOOLs on bits of the words, also with variable indexes and copied as a whole. samples/struct-array-addresses/*.mjs write the XML,
// and samples/struct-array-addresses*.gx3 are the same converted.
// The values are those of the CPU simulator of GX Works3 1.130 (R08EN) with the same XML imported and converted as a whole.
// Usage: node tools/check_struct_array_addresses.mjs <gx3sim>
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withMonitor } from './gx3_monitor.mjs';

const [, , executable] = process.argv;
assert.ok(executable, 'Usage: node tools/check_struct_array_addresses.mjs <gx3sim>');

const row = (area, first, values) => Object.fromEntries(values.map((value, i) => [`${area}${first + i}`, value]));
// The devices that are on, of `count` from `first`
const on = (first, count, places) => row('M', first, Array.from({ length: count }, (_, i) => places.includes(first + i)));
// 70001 and 1.5, low word first
const [low, high, real] = [4465, 1, 16320];
const samples = {
  build: {
    words: {
      ...row('D', 1000, [101, low, high, 103, 111, 112, 113, 121, 122, 0, real, 0]),
      ...row('D', 1020, [302, low, high, 103, 111, 112, 113, 122, 244, 0, real, 0]),
      ...row('D', 1040, [101, low, high, 103, 111, 112, 113, 3, 4, 0, real, 0]),
      ...row('D', 1100, [0, 11, 4476, 1, 13, 4478, 1, 15, 4480, 1, 0]),
      ...row('D', 1200, [1]),
      ...row('D', 1210, [1, 77, 302, 222, 244]),
      ...row('W', 20, [1, 2, 0, 0, 3, 4, 0]),
    },
    bits: {
      ...on(1000, 48, [1000, 1001, 1002, 1004, 1005, 1016, 1017, 1018, 1020, 1032, 1033, 1034, 1036, 1037]),
      ...row('B', 20, [true, false, false, true, false]),
    },
  },
  nested: {
    words: {
      ...row('D', 1300, [1, 2, 3, 4, 5, 6, 0, 0, 0, 0, 11, 0, 0, 14, 0, 16, 0]),
      ...row('D', 1340, [21, 26, 0]),
      ...row('D', 1350, [22, 23, 0, 0, 24, 25, 0]),
    },
    bits: on(1300, 60, [1300, 1302, 1309, 1340, 1354]),
  },
  bits: {
    words: {
      ...row('D', 1400, [1, 3, 2, 7, 3, 0, 4, 1, 5, 1, 0]),
      ...row('D', 1420, [11, 2, 0, 4, 0, 0, 0, 0, 15, 0]),
      ...row('D', 1440, [11, 12, 0, 0, 13, 14, 0, 0, 0, 0, 1, 21]),
    },
    bits: on(1440, 10, [1440, 1444]),
  },
  'word-bits': {
    words: {
      ...row('D', 1500, [10, -253, 11, 0, 0, 20, -251, 21, 0, 0, 30, -253, 31]),
      ...row('D', 1520, [5, 2]),
      ...row('D', 1550, [2, 4094, 22, 77, 0, 1, 4093, 21, 0, 0, 3, 4095, 23]),
      ...row('D', 1570, [1, 4093, 21, 77, 0, 2, 4094, 22, 0, 0, 3, 4095, 23]),
      ...row('D', 1590, [1, 4093, 21, 77, 0, 2, 4094, 22, 0, 0, 3, 4095, 23]),
    },
    bits: {},
  },
  'word-marks': {
    words: { ...row('D', 1620, [0, 4084, 0, 0, 0, 4090, 0, 0, 0, 4090, 0]), ...row('D', 1640, [5, 1]) },
    bits: on(1620, 4, [1620, 1622]),
  },
  'word-layout': {
    words: {
      ...row('D', 1660, [1, -32767, 7, 9, 0, 0, 0, 0, 0, 19]),
      ...row('D', 1680, [3, 5, 1, 3, 6, 1, 2, 7, 1, 8, 0]),
      ...row('D', 1702, [0, 17, 0, 18, 0]),
    },
    bits: {},
  },
};

const check = (project, { words, bits }) => withMonitor(executable, project, [], async ({ command, read }) => {
  for (let scan = 1; scan <= 3; scan += 1) {
    await command('step');
    for (const [kind, expected] of [['signed_word', words], ['auto', bits]]) {
      const names = Object.keys(expected);
      for (let at = 0; at < names.length; at += 32) {
        const part = names.slice(at, at + 32);
        const shown = await read(part, kind);
        part.forEach((name, i) => assert.equal(shown[i], expected[name], `${project}: ${name}, scan ${scan}`));
      }
    }
  }
});

const directory = mkdtempSync(join(tmpdir(), 'gx3-struct-array-addresses-'));
try {
  for (const [name, expected] of Object.entries(samples)) {
    const xml = join(directory, `${name}.xml`);
    execFileSync(process.execPath, [fileURLToPath(new URL(`../samples/struct-array-addresses/${name}.mjs`, import.meta.url)), xml]);
    await check(xml, expected);
    const suffix = name === 'build' ? '' : `-${name}`;
    await check(fileURLToPath(new URL(`../samples/struct-array-addresses${suffix}.gx3`, import.meta.url)), expected);
  }
} finally {
  rmSync(directory, { recursive: true, force: true });
}
console.log('Addresses of arrays of structures passed: the XML and the converted GX3 give the values of GX Works3 for 3 scans.');
