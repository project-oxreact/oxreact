// SPDX-License-Identifier: MIT
// Hand-assemble small Wasm binaries. No WAT compiler in either executable.
const header = [0, 97, 115, 109, 1, 0, 0, 0];
const i32 = 0x7f;
const sized = (bytes) => {
  if (bytes.length >= 128) throw new RangeError("fixture needs a longer LEB128 length");
  return [bytes.length, ...bytes];
};
const section = (id, body) => [id, ...sized(body)];
const vector = (items) => [items.length, ...items.flat()];
const name = (s) => sized([...Buffer.from(s)]);
const signature = (arity, result = i32) =>
  [0x60, ...vector(Array(arity).fill(i32)), ...vector(result ? [result] : [])];
const code = (ops) => sized([0, ...ops, 0x0b]);
const spin = [0x03, 0x40, 0x0c, 0, 0x0b]; // loop, br 0, end
const functions = [
  ["add", 0, [0x20, 0, 0x20, 1, 0x6a]],
  ["div", 0, [0x20, 0, 0x20, 1, 0x6d]],
  ["put", 1, [0x20, 0, 0x20, 1, 0x36, 2, 0]],
  ["load", 2, [0x20, 0, 0x28, 2, 0]],
  ["grow", 2, [0x20, 0, 0x40, 0]],
  ["spin", 3, spin],
];
const math = [
  ...header,
  ...section(1, vector([signature(2), signature(2, null), signature(1), signature(0, null)])),
  ...section(3, vector(functions.map(([, type]) => type))),
  ...section(5, [1, 0, 1]),
  ...section(7, vector(functions.map(([n], i) => [...name(n), 0, i]))),
  ...section(10, vector(functions.map(([, , ops]) => code(ops)))),
];
const calls = [
  ...header,
  ...section(1, vector([signature(1), signature(2)])),
  ...section(2, vector([[...name("host"), ...name("transform"), 0, 0]])),
  ...section(3, [2, 0, 1]),
  ...section(7, vector([[...name("apply"), 0, 1], [...name("viaHost"), 0, 2]])),
  ...section(10, vector([code([0x20, 0, 0x10, 0]), code([0x20, 0, 0x20, 1, 0x6a, 0x10, 0])])),
];
function start(body) {
  return [...header, ...section(1, vector([signature(0, null)])), ...section(3, [1, 0]),
    ...section(8, [0]), ...section(10, vector([code(body)]))];
}
const fixtures = {
  empty: header, math, calls,
  invalid: start([0x6a]), // add with no operands
  trappingStart: start([0]),
  spinStart: start(spin),
  oversize: [...header, ...section(5, [1, 0, 17])],
  unsupported: [...header, ...section(1, vector([signature(0, 0x7e)])), ...section(3, [1, 0]),
    ...section(7, vector([[...name("wide"), 0, 0]])), ...section(10, vector([code([0x42, 0])]))],
};
export const prelude = Object.entries(fixtures)
  .map(([key, bytes]) => `const ${key} = new Uint8Array([${bytes}]);`).join("\n") + "\n";
