// SPDX-License-Identifier: MIT
// Test realm only. Locale availability is a deliberate probe policy.
// The strings, digits, date order and separators all come from ICU4X.
export function installDateTime(global, host) {
  const available = new Set([
    "en", "en-US", "en-GB", "de-DE", "fr-FR", "es-ES", "it-IT", "pt-BR",
    "ja-JP", "zh-CN", "hi-IN", "ko-KR", "ar-EG", "pl-PL", "sv-SE", "ru-RU",
  ]);
  const states = new WeakMap();
  const Date = global.Date;

  function localeList(input) {
    if (input === undefined) return [];
    if (input === null) throw new TypeError("Invalid locale list");
    const list = typeof input === "string" ? [input] : Object(input);
    const tags = new Set();
    const length = Math.trunc(+list.length || 0);
    if (length > 256) throw new RangeError("Locale list exceeds probe limit");
    for (let i = 0; i < length; i++) {
      if (!(i in list)) continue;
      const item = list[i];
      if (item === null || !["object", "function", "string"].includes(typeof item))
        throw new TypeError("Invalid locale element");
      const tag = String(item);
      if (tag.includes("_")) throw new RangeError("Invalid language tag");
      tags.add(host.canonicalLocale(tag));
    }
    return [...tags];
  }

  function option(object, key, allowed) {
    const value = object[key];
    if (value === undefined) return "";
    if (typeof value === "symbol") throw new TypeError(key);
    const text = String(value);
    if (!allowed.includes(text)) throw new RangeError("Invalid " + key);
    return text;
  }

  function unsupported(reason) {
    throw new RangeError("Outside the UTC Gregorian probe: " + reason);
  }

  function build(locale, options) {
    if (options === null) throw new TypeError("Invalid options");
    const o = options === undefined ? {} : Object(options);
    option(o, "localeMatcher", ["lookup", "best fit"]);
    if (option(o, "formatMatcher", ["basic", "best fit"]) === "basic") unsupported("basic matcher");
    const calendar = o.calendar;
    if (typeof calendar === "symbol") throw new TypeError("calendar");
    if (calendar !== undefined && String(calendar).toLowerCase() !== "gregory") unsupported("calendar");
    if (o.numberingSystem !== undefined) unsupported("numberingSystem");
    const zone = o.timeZone;
    if (typeof zone === "symbol") throw new TypeError("timeZone");
    if (zone !== undefined && !["UTC", "ETC/UTC", "GMT", "ETC/GMT"].includes(String(zone).toUpperCase()))
      unsupported("timeZone");
    const hour12 = o.hour12;
    let cycle = option(o, "hourCycle", ["h11", "h12", "h23", "h24"]);
    if (hour12 !== undefined) cycle = hour12 ? "c12" : "c24";
    if (cycle === "h24") unsupported("h24");
    const numeric = ["numeric", "2-digit"];
    const names = ["long", "short", "narrow"];
    const weekday = option(o, "weekday", names);
    const year = option(o, "year", numeric);
    const month = option(o, "month", [...numeric, ...names]);
    const day = option(o, "day", numeric);
    const hour = option(o, "hour", numeric);
    const minute = option(o, "minute", numeric);
    const second = option(o, "second", numeric);
    const other = ["era", "dayPeriod", "timeZoneName", "fractionalSecondDigits"].find(k => o[k] !== undefined);
    const styles = ["short", "medium", "long", "full"];
    const dateStyle = option(o, "dateStyle", styles);
    const timeStyle = option(o, "timeStyle", styles);
    let date = (year && "Y") + (month && "M") + (day && "D") + (weekday && "E");
    if (dateStyle || timeStyle) {
      if (date || hour || minute || second || other) throw new TypeError("Styles cannot mix with component fields");
      if (timeStyle === "long" || timeStyle === "full") unsupported("zone names");
      return host.dateTimeFormatter(locale, dateStyle === "full" ? "YMDE" : dateStyle ? "YMD" : "",
        dateStyle === "full" ? "long" : dateStyle || "medium",
        timeStyle === "short" ? "minute" : timeStyle ? "second" : "", cycle, { fullYear: false, padded: false });
    }

    if (other) unsupported(other);
    if (year === "2-digit" || month === "narrow" || weekday === "narrow") unsupported("width");
    if (weekday && month && weekday !== month) unsupported("mixed text widths");
    if (month && day && (month === "2-digit") !== (day === "2-digit")) unsupported("mixed padding");
    if ((minute && !hour) || (second && !minute)) unsupported("time fields");
    if (!date && !hour) date = "YMD";
    const width = weekday || month;
    const length = width === "long" ? "long" : width === "short" ? "medium" : "short";
    const padded = day === "2-digit" || month === "2-digit" || (!date && hour === "2-digit");
    return host.dateTimeFormatter(locale, date, length, second ? "second" : minute ? "minute" : hour ? "hour" : "",
      cycle, { fullYear: date.includes("Y"), padded });
  }

  function state(self) {
    const record = states.get(self);
    if (!record) throw new TypeError("Invalid DateTimeFormat receiver");
    return record;
  }

  function DateTimeFormat(locales, options) {
    if (!new.target) return new DateTimeFormat(locales, options);
    const tags = localeList(locales);
    const locale = tags.length ? tags.find(tag => available.has(tag)) : "en-US";
    if (!locale) unsupported("locale");
    const format = build(locale, options);
    const render = (value, parts) => {
      // ToNumber and TimeClip belong to JavaScript, including negative
      // fractional milliseconds, invalid dates and throwing valueOf.
      const date = value === undefined ? new Date() : new Date(+value);
      if (!Number.isFinite(date.getTime())) throw new RangeError("Invalid time value");
      return format([date.getUTCFullYear(), date.getUTCMonth() + 1, date.getUTCDate(),
        date.getUTCHours(), date.getUTCMinutes(), date.getUTCSeconds()], parts);
    };
    states.set(this, { format: value => render(value, false), render });
  }

  Object.defineProperties(DateTimeFormat.prototype, {
    [Symbol.toStringTag]: { value: "Intl.DateTimeFormat", configurable: true },
    format: { get() { return state(this).format; }, configurable: true },
    formatToParts: {
      value(value) { return state(this).render(value, true); },
      configurable: true, writable: true,
    },
  });
  Object.defineProperty(DateTimeFormat, "supportedLocalesOf", {
    value(locales, options) {
      if (options === null) throw new TypeError("Invalid options");
      option(Object(options), "localeMatcher", ["lookup", "best fit"]);
      return localeList(locales).filter(tag => available.has(tag));
    },
    configurable: true, writable: true,
  });
  Object.defineProperty(global.Intl, "DateTimeFormat", {
    value: DateTimeFormat, configurable: true, writable: true,
  });
}
