// SPDX-License-Identifier: MIT
// QuickJS-ng omits the web's legacy RegExp constructor properties. Observe
// successful builtin executions, including the ones used by String.match.
// Keep only the last match in this realm. A failed search leaves it intact.
(() => {
  const Native = RegExp;
  if (Object.hasOwn(Native, "$1")) return;
  const apply = Reflect.apply;
  const builtin = Native.prototype.exec;
  const slice = String.prototype.slice;
  let input = "", source = "", at = 0, whole = "", last = "", captures = [];

  // A concise method, like the original exec, is not a constructor.
  const { exec } = {
    exec(string) {
      const result = apply(builtin, this, [string]);
      if (result !== null) {
        source = input = result.input;
        at = result.index;
        whole = result[0];
        last = result.length > 1 ? result[result.length - 1] ?? "" : "";
        captures = [];
        for (let i = 1; i <= 9 && i < result.length; i++) captures[i - 1] = result[i] ?? "";
      }
      return result;
    },
  };
  Object.defineProperty(Native.prototype, "exec", { value: exec });

  function legacy(names, read, write) {
    for (const key of names) {
      Object.defineProperty(Native, key, {
        configurable: true,
        get() {
          if (this !== Native) throw new TypeError("Incompatible RegExp receiver");
          return read();
        },
        set: write ?? function (_) {},
      });
    }
  }
  legacy(["input", "$_"], () => input, function (value) {
    if (this !== Native) throw new TypeError("Incompatible RegExp receiver");
    input = `${value}`;
  });
  legacy(["lastMatch", "$&"], () => whole);
  legacy(["lastParen", "$+"], () => last);
  legacy(["leftContext", "$`"], () => apply(slice, source, [0, at]));
  legacy(["rightContext", "$'"], () => apply(slice, source, [at + whole.length]));
  for (let i = 0; i < 9; i++) legacy(["$" + (i + 1)], () => i < captures.length ? captures[i] : "");
})();
