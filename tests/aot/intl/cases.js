// SPDX-License-Identifier: MIT
// Same source and numeric timestamps in every realm. No parsing of local times.
(() => {
  const D = Intl.DateTimeFormat;
  const rows = [];
  function test(group, id, run) {
    try {
      rows.push({group, id, value: run()});
    } catch (e) {
      rows.push({group, id, error: e.name});
    }
  }
  const ms = Date.UTC(2024, 1, 29, 17, 6, 7, 890);
  const single = Date.UTC(2023, 0, 3, 4, 5, 6);
  function output(locale, options, values = [ms, single]) {
    const f = new D(locale, {timeZone: "UTC", ...options});
    const bound = f.format;
    return values.map(value => ({text: bound(value), parts: f.formatToParts(value)}));
  }
  const cases = {
    default: {},
    short: {dateStyle: "short"},
    medium: {dateStyle: "medium"},
    long: {dateStyle: "long"},
    full: {dateStyle: "full"},
    hm: {timeStyle: "short"},
    hms: {timeStyle: "medium"},
    combined: {dateStyle: "short", timeStyle: "short"},
    verbose: {dateStyle: "full", timeStyle: "medium"},
    padded: {year: "numeric", month: "2-digit", day: "2-digit"},
    text: {year: "numeric", month: "long", day: "numeric"},
    weekday: {weekday: "long"},
    h23: {hourCycle: "h23", hour: "2-digit", minute: "2-digit", second: "2-digit"},
    h12: {hour12: true, timeStyle: "short"},
  };
  for (const locale of ["en-US","en-GB","de-DE","fr-FR","es-ES","it-IT","pt-BR","ja-JP",
                        "zh-CN","hi-IN","ko-KR","ar-EG","pl-PL","sv-SE","ru-RU"]) {
    for (const [mode, opts] of Object.entries(cases)) {
      test("format", locale + "/" + mode, () => output(locale, opts));
    }
  }
  for (const [id, opts] of Object.entries({
    year: {year: "numeric"}, month: {month: "long"}, monthYear: {month: "short", year: "numeric"},
    monthDay: {month: "long", day: "numeric"}, day: {day: "numeric"},
    shortWeekday: {weekday: "short"}, hour: {hour: "numeric", hour12: false},
    numericTime: {hour: "numeric", minute: "2-digit", hour12: false},
    hourCycle11: {hourCycle: "h11", timeStyle: "medium"},
    precedence: {hourCycle: "h12", hour12: false, timeStyle: "medium"},
    gregory: {calendar: "gregory", dateStyle: "medium"},
    alias: {timeZone: "Etc/UTC", dateStyle: "full"},
  })) test("fields", id, () => output("en-US", opts, [0, ms]));

  test("semantics", "utc-edges", () => output("de-DE", {dateStyle: "long", timeStyle: "medium"},
    [new Date(ms), -1, 0, -0.9, 86399999, 86400000, Date.UTC(2000, 1, 29), Date.UTC(1900, 2, 1)]));
  test("semantics", "coercion", () => output("en-US", {}, [null, false, "0", {valueOf: () => ms}]));
  test("semantics", "bound", () => {
    const f = D("en-US", {dateStyle: "full", timeZone: "UTC"});
    const g = f.format;
    return [g === f.format, g.call(null, ms), Object.prototype.toString.call(f)];
  });
  test("semantics", "default-locale", () => new D().format(0));
  test("semantics", "fallback", () => output(["zz-ZZ", "fr-fr"], {dateStyle: "long"}));
  test("semantics", "supported", () => D.supportedLocalesOf(["en-us", "zz-ZZ", "DE-de", "en-US"]));
  test("semantics", "now", () => {
    const f = D("de-DE", {dateStyle: "full", timeZone: "utc"});
    const before = Date.now();
    const value = f.format();
    return [f.format(before), f.format(Date.now())].includes(value);
  });

  const utc = new D("en-US", {timeZone: "UTC"});
  for (const [id, value] of Object.entries({
    nan: NaN, infinite: Infinity, over: 8640000000000001, under: -8640000000000001,
    date: new Date(NaN), symbol: Symbol(), bigint: 2n, text: "bad date",
    throwing: {valueOf() { throw new SyntaxError("sentinel"); }},
  })) test("invalid", id, () => utc.format(value));
  test("invalid", "invalid-parts", () => utc.formatToParts(NaN));
  test("invalid", "brand", () => D.prototype.formatToParts.call({}, ms));
  test("invalid", "getter-brand", () => Object.getOwnPropertyDescriptor(D.prototype, "format").get.call({}));
  for (const [id, value] of Object.entries({
    nullLocale: null, badElement: [3], underscore: "en_us", empty: "", shortTag: "x",
    region: "fr-1234-!", invalidTail: ["en-US", "bad_tag"],
  })) test("invalid", id, () => new D(value).format(ms));
  for (const [id, opts] of Object.entries({
    nullOptions: null, zone: {timeZone: "Mars/Nowhere"}, dayWidth: {day: "wide"},
    emptyStyle: {dateStyle: ""}, style: {dateStyle: "tiny"}, time: {timeStyle: "default"},
    cycle: {hourCycle: "h13"}, yearStyle: {year: "long"}, matcher: {localeMatcher: "none"},
    mixed: {dateStyle: "medium", hour: "numeric"}, fractions: {fractionalSecondDigits: 4},
    invalidCalendar: {calendar: "!"}, zoneSymbol: {timeZone: Symbol()},
    getter: {get timeZone() { throw new URIError("sentinel"); }},
  })) test("invalid", id, () => new D("en-US", opts).format(ms));

  // Valid requests which require capabilities beyond the experiment.
  for (const [id, opts] of Object.entries({
    pacific: {timeZone: "America/Los_Angeles", timeStyle: "medium"},
    named: {timeZoneName: "short"}, longTime: {timeStyle: "long"}, fullTime: {timeStyle: "full"},
    h24: {timeStyle: "short", hourCycle: "h24"}, milliseconds: {fractionalSecondDigits: 3},
    era: {era: "long"}, calendar: {calendar: "buddhist"}, digits: {numberingSystem: "arab"},
    yearWidth: {year: "2-digit"}, narrow: {weekday: "narrow"}, period: {dayPeriod: "long"},
  })) test("unsupported", id, () => output("en-US", opts));
  test("unsupported", "extension", () => output("en-u-ca-japanese", {}));
  test("unsupported", "other-locale", () => output("th-TH", {}));
  test("unsupported", "timeclip-boundary", () => utc.format(8640000000000000));
  test("unsupported", "historical", () => utc.format(Date.UTC(1520, 2, 5)));
  test("missing", "resolvedOptions", () => typeof utc.resolvedOptions);
  test("missing", "formatRange", () => typeof utc.formatRange);
  test("missing", "formatRangeToParts", () => typeof utc.formatRangeToParts);
  test("missing", "date-prototype", () => new Date(ms).toLocaleDateString("de-DE", {dateStyle: "full", timeZone: "UTC"}));
  return JSON.stringify(rows);
})()
