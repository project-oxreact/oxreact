// SPDX-License-Identifier: MIT
// The wire carries a graph of data records, never VM values or executable
// bytecode. All constructors on the receiving side come from fixed tables.
import { blobBytes } from "./fetch.js";

function codec(host) {
  const views = [DataView, Int8Array, Uint8Array, Uint8ClampedArray, Int16Array,
    Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array,
    BigInt64Array, BigUint64Array];
  const errors = [TypeError, RangeError, ReferenceError, SyntaxError, URIError, EvalError, Error];
  const { base64Encode, base64Decode } = host;
  const { parse, stringify } = JSON;
  const transfer = ArrayBuffer.prototype.transfer;
  function fail(value) {
    const error = new Error(typeof value === "function" ? String(value) + " could not be cloned." : "Value could not be cloned.");
    error.name = "DataCloneError";
    throw error;
  }

  function encode(value, transfers = []) {
    const records = [];
    const ids = new Map();
    function ref(v) {
      if (v === null || typeof v === "string" || typeof v === "boolean") return v;
      if (typeof v === "undefined") return ["undefined"];
      if (typeof v === "bigint") return ["bigint", String(v)];
      if (typeof v === "number") {
        if (Object.is(v, -0)) return ["number", "-0"];
        return Number.isFinite(v) ? v : ["number", String(v)];
      }
      if (typeof v !== "object") fail(v);
      if (ids.has(v)) return ["ref", ids.get(v)];
      const id = records.length;
      ids.set(v, id);
      records.push(null);
      if (v instanceof ArrayBuffer) {
        if (v.detached) fail(v);
        records[id] = ["buffer", base64Encode(new Uint8Array(v), false)];
      } else if (ArrayBuffer.isView(v)) {
        const type = views.findIndex(C => v instanceof C);
        if (type < 0 || v.buffer.detached) fail(v);
        records[id] = ["view", type, ref(v.buffer), v.byteOffset, type ? v.length : v.byteLength];
      } else if (v instanceof Date) records[id] = ["date", ref(v.getTime())];
      else if (v instanceof RegExp) records[id] = ["regexp", v.source, v.flags];
      else if (v instanceof Map) records[id] = ["map", Array.from(v, ([k, x]) => [ref(k), ref(x)])];
      else if (v instanceof Set) records[id] = ["set", Array.from(v, ref)];
      else if (typeof Blob === "function" && v instanceof Blob) {
        const bytes = base64Encode(blobBytes(v), false);
        records[id] = typeof File === "function" && v instanceof File
          ? ["file", bytes, v.type, v.name, v.lastModified] : ["blob", bytes, v.type];
      } else if (v instanceof Error) {
        records[id] = ["error", errors.findIndex(C => v instanceof C), String(v.message),
          String(v.stack ?? ""), Object.hasOwn(v, "cause") ? ref(v.cause) : null, Object.hasOwn(v, "cause")];
      } else {
        const array = Array.isArray(v);
        if (!array && (Object.prototype.toString.call(v) !== "[object Object]" ||
            (typeof Node === "function" && v instanceof Node) ||
            (typeof MessagePort === "function" && v instanceof MessagePort))) fail(v);
        const fields = Object.keys(v).map(key => [key, ref(v[key])]);
        records[id] = array ? ["array", fields, v.length] : ["object", fields];
      }
      return ["ref", id];
    }
    const root = ref(value);
    const text = stringify([root, records]);
    // Validate every transfer after getters have run, before detaching any.
    const unique = new Set();
    for (const b of transfers) {
      if (!(b instanceof ArrayBuffer) || b.detached || unique.has(b)) fail(b);
      unique.add(b);
    }
    for (const b of unique) transfer.call(b);
    return text;
  }

  function decode(text) {
    const [root, records] = parse(text);
    const objects = [];
    function constructorAt(table, index) {
      if (!Number.isInteger(index) || index < 0 || index >= table.length) fail();
      return table[index];
    }
    function get(token) {
      if (!Array.isArray(token)) return token;
      switch (token[0]) {
        case "undefined": return undefined;
        case "number": return Number(token[1]);
        case "bigint": return BigInt(token[1]);
        case "ref": {
          const id = token[1];
          if (!Number.isInteger(id) || id < 0 || id >= objects.length) fail();
          return objects[id];
        }
        default: fail();
      }
    }
    // Allocate shells first. Views can refer forward to buffers and a map
    // can contain itself, including as a key.
    for (const [tag, a, b, c, d] of records) {
      let item;
      switch (tag) {
        case "array": item = new Array(b); break;
        case "object": item = {}; break;
        case "map": item = new Map(); break;
        case "set": item = new Set(); break;
        case "buffer": item = base64Decode(a, false).buffer; break;
        case "view": break;
        case "date": item = new Date(get(a)); break;
        case "regexp": item = new RegExp(a, b); break;
        case "error": {
          const C = constructorAt(errors, a);
          item = new C(b);
          item.stack = c;
          break;
        }
        case "blob": item = new Blob([base64Decode(a, false)], {type: b}); break;
        case "file": item = new File([base64Decode(a, false)], c, {type: b, lastModified: d}); break;
        default: fail();
      }
      objects.push(item);
    }
    records.forEach(([tag, type, buffer, offset, length], id) => {
      if (tag === "view") {
        const C = constructorAt(views, type);
        const backing = get(buffer);
        if (!(backing instanceof ArrayBuffer)) fail();
        objects[id] = new C(backing, offset, length);
      }
    });
    records.forEach(([tag, fields, , , cause, hasCause], id) => {
      const item = objects[id];
      if (tag === "object" || tag === "array") {
        for (const [key, ref] of fields) Object.defineProperty(item, key,
          {value: get(ref), writable: true, enumerable: true, configurable: true});
      } else if (tag === "map") {
        for (const [k, v] of fields) item.set(get(k), get(v));
      } else if (tag === "set") {
        for (const v of fields) item.add(get(v));
      } else if (tag === "error" && hasCause) {
        Object.defineProperty(item, "cause", {value: get(cause), writable: true, configurable: true});
      }
    });
    return get(root);
  }
  return { encode, decode };
}

// Snapshot a blob worker at construction, before a synchronous revocation.
// The existing registry still owns fetch and object URL semantics.
function scriptBlobs(host) {
  const { blobRegister, blobRevoke, utf8Decode } = host;
  const scripts = new Map();
  host.blobRegister = (bytes, mime) => {
    const url = blobRegister(bytes, mime);
    if (url && /^(?:text|application)\/(?:java|ecma)script(?:;|$)/i.test(mime)) scripts.set(url, bytes);
    return url;
  };
  host.blobRevoke = url => {
    scripts.delete(url.split("#")[0]);
    blobRevoke(url);
  };
  return url => {
    const bytes = scripts.get(url.split("#")[0]);
    return bytes ? utf8Decode(bytes) : undefined;
  };
}
