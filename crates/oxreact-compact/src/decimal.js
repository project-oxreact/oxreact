// SPDX-License-Identifier: MIT
// The compact profile implements standard decimal notation with Latin digits.
// Do not expose unrelated Intl constructors until they have real backends.
export function installDecimal(global, host) {
  const supported = new Set([
    "en", "en-US", "en-GB", "de", "de-DE", "fr", "fr-FR", "es", "es-ES",
    "it", "it-IT", "pt", "pt-BR", "ja", "ja-JP", "zh", "zh-CN", "hi", "hi-IN",
  ]);
  function locales(input) {
    if (input === undefined) return [];
    if (input === null) throw new TypeError("Invalid locale list");
    const list = typeof input === "string" ? [input] : Array.from(input);
    const names = new Set();
    for (const value of list) {
      if (typeof value !== "string" && (typeof value !== "object" || !value)) throw new TypeError("Invalid locale");
      const tag = String(value);
      if (tag.includes("_")) throw new RangeError("Invalid locale");
      names.add(host.canonicalLocale(tag));
    }
    return [...names];
  }
  function lookup(locale) {
    if (supported.has(locale)) return locale;
    const [language] = locale.split("-");
    return supported.has(language) ? language : undefined;
  }
  function digits(input, min, max, fallback) {
    if (input === undefined) return fallback;
    const number = +input;
    if (!(number >= min && number <= max)) throw new RangeError("Invalid digit count");
    return Math.floor(number);
  }
  const formats = new WeakMap();
  function NumberFormat(localesArg, options = {}) {
    if (!new.target) return new NumberFormat(localesArg, options);
    const locale = locales(localesArg).map(lookup).find(Boolean) ?? global.navigator.language;
    for (const [key, value] of Object.entries({
      style: "decimal", notation: "standard", numberingSystem: "latn",
      roundingMode: "halfExpand", roundingPriority: "auto", roundingIncrement: 1,
      trailingZeroDisplay: "auto", minimumSignificantDigits: undefined, maximumSignificantDigits: undefined,
    })) {
      const requested = options[key];
      if (requested !== undefined && requested !== value) throw new RangeError("Unsupported number format option " + key);
    }
    const integer = digits(options.minimumIntegerDigits, 1, 21, 1);
    const min = digits(options.minimumFractionDigits, 0, 100, 0);
    const max = digits(options.maximumFractionDigits, min, 100, Math.max(3, min));
    const signDisplay = String(options.signDisplay ?? "auto");
    let useGrouping = options.useGrouping;
    if (useGrouping === undefined || useGrouping === "true" || useGrouping === "false") useGrouping = "auto";
    else if (useGrouping === true) useGrouping = "always";
    else if (!useGrouping) useGrouping = false;
    const decimal = host.decimalFormatter(locale, String(useGrouping), signDisplay, integer, min, max);
    const format = value => {
      const number = typeof value === "bigint" ? value : +value;
      if (Number.isNaN(number)) return "NaN";
      if (number === Infinity || number === -Infinity) {
        const prefix = number < 0 ? signDisplay === "never" ? "" : "-"
          : ["always", "exceptZero"].includes(signDisplay) ? "+" : "";
        return prefix + "∞";
      }
      return decimal(Object.is(number, -0) ? "-0" : String(number));
    };
    formats.set(this, { format, options: {
      locale, numberingSystem: "latn", style: "decimal", minimumIntegerDigits: integer,
      minimumFractionDigits: min, maximumFractionDigits: max, useGrouping, notation: "standard",
      signDisplay, roundingIncrement: 1, roundingMode: "halfExpand", roundingPriority: "auto", trailingZeroDisplay: "auto",
    }});
  }
  Object.defineProperties(NumberFormat.prototype, {
    [Symbol.toStringTag]: { value: "Intl.NumberFormat", configurable: true },
    format: { get() { return formats.get(this).format; }, configurable: true },
    resolvedOptions: { value() { return { ...formats.get(this).options }; }, configurable: true, writable: true },
  });
  NumberFormat.supportedLocalesOf = requested => locales(requested).filter(lookup);
  const intl = {};
  Object.defineProperties(intl, {
    [Symbol.toStringTag]: { value: "Intl", configurable: true },
    NumberFormat: { value: NumberFormat, configurable: true, writable: true },
  });
  Object.defineProperty(global, "Intl", { value: intl, configurable: true, writable: true });
  for (const type of [Number, BigInt]) {
    const unbox = type.prototype.valueOf;
    Object.defineProperty(type.prototype, "toLocaleString", {
      configurable: true, writable: true,
      value(locales, options) {
        const number = unbox.call(this);
        return new NumberFormat(locales, options).format(number);
      },
    });
  }
}
