// SPDX-License-Identifier: MIT
// Private to the runtime. Windows, dedicated workers and IDB use one graph
// format. In-process copies skip the JSON and base64 wire representation.
import { shared } from "../related-realms.js";

const instances = new WeakMap();
const brands = shared("clone.prototypes", () => new WeakMap());
const blobs = shared("clone.blobs", () => new WeakMap());
const { parse, stringify } = JSON;
const { defineProperty, getOwnPropertyDescriptor, getPrototypeOf, hasOwn, is, keys, setPrototypeOf } = Object;
const { isArray } = Array;
const { isView } = ArrayBuffer;
const { isFinite, isInteger } = Number;
const uncurry = method => Function.call.bind(method);
const functionText = uncurry(Function.prototype.toString);
const getter = (proto, key) => uncurry(getOwnPropertyDescriptor(proto, key).get);
const detached = getter(ArrayBuffer.prototype, "detached");
const transfer = uncurry(ArrayBuffer.prototype.transferToFixedLength);
const typed = getPrototypeOf(Uint8Array.prototype);
const viewName = getter(typed, Symbol.toStringTag);
const viewBuffer = getter(typed, "buffer");
const viewOffset = getter(typed, "byteOffset");
const viewLength = getter(typed, "length");
const dataBuffer = getter(DataView.prototype, "buffer");
const dataOffset = getter(DataView.prototype, "byteOffset");
const dataLength = getter(DataView.prototype, "byteLength");
const views = [DataView, Int8Array, Uint8Array, Uint8ClampedArray, Int16Array,
  Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array,
  BigInt64Array, BigUint64Array];
if (typeof Float16Array === "function") views.push(Float16Array);
const viewNames = views.map(C => C.name);
const errors = [TypeError, RangeError, ReferenceError, SyntaxError, URIError, EvalError, Error];
const errorNames = errors.map(C => C.name);
const boxes = [Boolean, Number, String, BigInt].map(C => uncurry(C.prototype.valueOf));
const dateValue = uncurry(Date.prototype.getTime);
const regexpSource = getter(RegExp.prototype, "source");
const flags = [["hasIndices","d"], ["global","g"], ["ignoreCase","i"], ["multiline","m"],
  ["dotAll","s"], ["unicode","u"], ["unicodeSets","v"], ["sticky","y"]]
  .filter(([key]) => hasOwn(RegExp.prototype, key))
  .map(([key, letter]) => [getter(RegExp.prototype, key), letter]);
const mapGet = uncurry(Map.prototype.get);
const mapHas = uncurry(Map.prototype.has);
const indexOf = uncurry(Array.prototype.indexOf);
const each = uncurry(Array.prototype.forEach);
const mapEach = uncurry(Map.prototype.forEach);
const setEach = uncurry(Set.prototype.forEach);
const mapSet = uncurry(Map.prototype.set);
const setAdd = uncurry(Set.prototype.add);
const weakGet = uncurry(WeakMap.prototype.get);
const weakSet = uncurry(WeakMap.prototype.set);
const Bytes = Uint8Array;
const toNumber = Number, toBigInt = BigInt, toString = String;
const MapCtor = Map, SetCtor = Set, DateCtor = Date, RegExpCtor = RegExp;
const ArrayCtor = Array, ObjectCtor = Object, ErrorCtor = Error;

function fail(message = "Value could not be cloned.") {
  const error = new ErrorCtor(message);
  error.name = "DataCloneError";
  throw error;
}

function check(ok) {
  if (!ok) fail();
}

function attached(value) {
  try { return !detached(value); }
  catch { return false; }
}

// Use intrinsic accessors for the payload. A user-supplied Symbol.toStringTag,
// constructor, buffer property or iterator must not control the clone.
for (const [C, kind] of [[Map,"map"], [Set,"set"], [Date,"date"], [RegExp,"regexp"],
  [ArrayBuffer,"buffer"], [WeakMap,"reject"], [WeakSet,"reject"], [Symbol,"reject"],
  [globalThis.WeakRef,"reject"], [globalThis.FinalizationRegistry,"reject"],
  [globalThis.SharedArrayBuffer,"reject"], [globalThis.Iterator,"reject"],
  [Boolean,0], [Number,1], [String,2], [BigInt,3]]) {
  if (C) weakSet(brands, C.prototype, kind);
}

// Async generators have their own iterator hierarchy.
weakSet(brands, getPrototypeOf((async function* () {}).prototype), "reject");

export function codec(host) {
  return weakGet(instances, host);
}

export function installCodec(host, inspect) {
  const { base64Encode, base64Decode } = host;
  let BlobCtor, FileCtor;
  // Same-origin windows share metadata, never the receiver's constructors.
  host.markBlob = (item, bytes, type, name, modified) => {
    check(isView(bytes) && viewName(bytes) === "Uint8Array" && typeof type === "string");
    check(name === undefined || (typeof name === "string" && isInteger(modified)));
    weakSet(blobs, item, [bytes, type, name, modified]);
  };
  function prepare(global) {
    BlobCtor = global.Blob;
    FileCtor = global.File;
    for (const C of [global.EventTarget, global.Event, global.CryptoKey]) {
      if (C) weakSet(brands, C.prototype, "reject");
    }
  }

  function kindOf(item) {
    const kind = inspect(item);
    if (kind !== "object") return kind;
    if (isArray(item)) return "array";
    if (isView(item)) return "view";
    if (weakGet(blobs, item)) return "blob";
    for (let p = getPrototypeOf(item); p; p = getPrototypeOf(p)) {
      const brand = weakGet(brands, p);
      if (brand !== undefined) return brand;
      // A proxy in a prototype chain can trap getPrototypeOf or loop.
      if (inspect(p) === "reject") break;
    }
    return "object";
  }

  function graph(value, transfers, wire, deliver) {
    const records = [], ids = new MapCtor(), moving = new MapCtor();
    for (const b of transfers) {
      check(attached(b) && !mapHas(moving, b));
      mapSet(moving, b, null);
    }
    const bytes = view => wire ? base64Encode(view, false) : new Bytes(view);
    function ref(v, depth = 0) {
      if (v === null || typeof v === "string" || typeof v === "boolean") return v;
      if (v === undefined) return ["undefined"];
      if (typeof v === "bigint") return ["bigint", toString(v)];
      if (typeof v === "number") {
        if (is(v, -0)) return ["number", "-0"];
        return isFinite(v) ? v : ["number", toString(v)];
      }
      if (typeof v === "function" && inspect(v) !== "reject") {
        fail(functionText(v) + " could not be cloned.");
      }
      if (typeof v !== "object") fail();
      if (mapHas(ids, v)) return ["ref", mapGet(ids, v)];
      check(depth < 512);
      const id = records.length;
      mapSet(ids, v, id);
      records.push(null);
      const child = x => ref(x, depth + 1);
      const kind = kindOf(v);
      switch (kind) {
        case "reject": fail(); break;
        case "buffer":
          check(attached(v));
          if (mapHas(moving, v)) mapSet(moving, v, id);
          else records[id] = ["buffer", bytes(new Bytes(v))];
          break;
        case "view": {
          const name = viewName(v);
          const index = name === undefined ? 0 : indexOf(viewNames, name);
          check(index >= 0);
          const backing = index ? viewBuffer(v) : dataBuffer(v);
          check(attached(backing));
          records[id] = ["view", index, child(backing), index ? viewOffset(v) : dataOffset(v),
            index ? viewLength(v) : dataLength(v)];
          break;
        }
        case "date": records[id] = ["date", child(dateValue(v))]; break;
        case "regexp": {
          let options = "";
          for (const [read, letter] of flags) if (read(v)) options += letter;
          records[id] = ["regexp", regexpSource(v), options];
          break;
        }
        case "map": {
          // Snapshot membership before a nested accessor can mutate it.
          const entries = [];
          mapEach(v, (x, k) => entries.push([k, x]));
          records[id] = ["map", entries.map(([k, x]) => [child(k), child(x)])];
          break;
        }
        case "set": {
          const entries = [];
          setEach(v, x => entries.push(x));
          records[id] = ["set", entries.map(child)];
          break;
        }
        case "blob": {
          const [data, type, name, modified] = weakGet(blobs, v);
          records[id] = name === undefined ? ["blob", bytes(data), type] :
            ["file", bytes(data), type, name, modified];
          break;
        }
        case "error": {
          const index = indexOf(errorNames, v.name);
          const message = getOwnPropertyDescriptor(v, "message");
          const cause = getOwnPropertyDescriptor(v, "cause");
          const hasCause = !!cause && hasOwn(cause, "value");
          const stack = v.stack;
          records[id] = ["error", index < 0 ? errors.length - 1 : index,
            message && hasOwn(message, "value") ? toString(message.value) : null,
            typeof stack === "string" ? stack : "", hasCause ? child(cause.value) : null, hasCause];
          break;
        }
        case "array":
        case "object": {
          const fields = [];
          records[id] = kind === "array" ? ["array", fields, v.length] : ["object", fields];
          for (const key of keys(v)) {
            if (hasOwn(v, key)) fields.push([key, child(v[key])]);
          }
          break;
        }
        default: records[id] = ["box", child(boxes[kind](v))];
      }
      return ["ref", id];
    }
    const root = ref(value);
    // Transferred bytes are observed after all getters. Validate the whole
    // list again before committing, including entries absent from the graph.
    mapEach(moving, (id, b) => {
      check(attached(b));
      if (id !== null) records[id] = ["buffer", bytes(new Bytes(b))];
    });
    const result = deliver([root, records]);
    mapEach(moving, (_, b) => check(attached(b)));
    // The receiver owns its copy already. Discard the source bytes.
    mapEach(moving, (_, b) => transfer(b, 0));
    return result;
  }

  // Only fixed record layouts are accepted. In particular a view's backing
  // must be a buffer reference, never an array length or constructor name.
  function restore(graph, wire) {
    const tuple = (item, size) => check(isArray(item) && item.length === size);
    const uint = n => isInteger(n) && n >= 0 && n <= 0xffffffff;
    tuple(graph, 2);
    const [root, records] = graph;
    check(isArray(records));
    const objects = new ArrayCtor(records.length);
    function bytes(data) {
      if (!wire) return data;
      check(typeof data === "string");
      const decoded = base64Decode(data, false);
      check(decoded && base64Encode(decoded, false) === data);
      return decoded;
    }
    function get(token) {
      if (token === null || typeof token === "string" || typeof token === "boolean" || isFinite(token)) return token;
      check(isArray(token));
      if (token[0] === "undefined") { tuple(token, 1); return undefined; }
      tuple(token, 2);
      const v = token[1];
      switch (token[0]) {
        case "number":
          check(v === "-0" || v === "NaN" || v === "Infinity" || v === "-Infinity");
          return toNumber(v);
        case "bigint":
          check(typeof v === "string" && /^-?(0|[1-9][0-9]*)$/.test(v));
          return toBigInt(v);
        case "ref":
          check(uint(v) && v < records.length && hasOwn(objects, v));
          return objects[v];
        default: fail();
      }
    }
    // Allocate shells first, then views (including forward references),
    // then edges. Cycles never recurse through the decoder.
    each(records, (record, id) => {
      check(isArray(record));
      const [tag, a, b, c, d, hasCause] = record;
      let item;
      switch (tag) {
        case "object": tuple(record, 2); item = {}; break;
        case "array": tuple(record, 3); check(uint(b)); item = new ArrayCtor(b); break;
        case "map": tuple(record, 2); item = new MapCtor(); break;
        case "set": tuple(record, 2); item = new SetCtor(); break;
        case "buffer": tuple(record, 2); item = viewBuffer(bytes(a)); break;
        case "view": tuple(record, 5); return;
        case "date": {
          tuple(record, 2);
          const time = get(a);
          check(typeof time === "number");
          item = new DateCtor(time);
          break;
        }
        case "regexp":
          tuple(record, 3);
          check(typeof a === "string" && typeof b === "string");
          item = new RegExpCtor(a, b);
          break;
        case "box": {
          tuple(record, 2);
          const value = get(a);
          check(["boolean","number","bigint","string"].includes(typeof value));
          item = ObjectCtor(value);
          break;
        }
        case "error": {
          tuple(record, 6);
          check(uint(a) && a < errors.length && (b === null || typeof b === "string") &&
            typeof c === "string" && typeof hasCause === "boolean" && (hasCause || d === null));
          const C = errors[a];
          item = b === null ? new C() : new C(b);
          defineProperty(item, "stack", {value:c, writable:true, configurable:true});
          break;
        }
        case "blob":
          tuple(record, 3);
          check(typeof b === "string");
          item = new BlobCtor([bytes(a)], {type:b});
          break;
        case "file":
          tuple(record, 5);
          check(typeof b === "string" && typeof c === "string" && isInteger(d));
          item = new FileCtor([bytes(a)], c, {type:b, lastModified:d});
          break;
        default: fail();
      }
      objects[id] = item;
    });
    each(records, ([tag, type, buffer, offset, length], id) => {
      if (tag !== "view") return;
      check(uint(type) && type < views.length && uint(offset) && uint(length));
      tuple(buffer, 2);
      check(buffer[0] === "ref" && uint(buffer[1]) && records[buffer[1]]?.[0] === "buffer");
      const C = views[type];
      objects[id] = new C(get(buffer), offset, length);
    });
    each(records, ([tag, fields, , , cause, hasCause], id) => {
      const item = objects[id];
      if (tag === "error" && hasCause) {
        defineProperty(item, "cause", {value:get(cause), writable:true, configurable:true});
      }
      if (!["object", "array", "map", "set"].includes(tag)) return;
      check(isArray(fields));
      for (const field of fields) {
        if (tag === "set") { setAdd(item, get(field)); continue; }
        tuple(field, 2);
        const [key, token] = field;
        if (tag === "map") mapSet(item, get(key), get(token));
        else {
          check(typeof key === "string" && !hasOwn(item, key));
          if (tag === "array" && uint(+key) && toString(+key) === key && +key !== 0xffffffff) check(+key < item.length);
          defineProperty(item, key, {value:get(token), writable:true, enumerable:true, configurable:true});
        }
      }
    });
    return get(root);
  }

  function encode(value, transfers = [], send = text => text) {
    return graph(value, transfers, true, data => {
      // The wire consists solely of private arrays and primitives. Do not
      // let an inherited toJSON hook observe or rewrite any of the records.
      if ("toJSON" in ArrayCtor.prototype) {
        const strip = item => {
          if (!isArray(item)) return;
          setPrototypeOf(item, null);
          each(item, strip);
        };
        strip(data);
      }
      return send(stringify(data));
    });
  }
  function decode(text) {
    try { return restore(parse(text), true); }
    catch { fail(); }
  }
  function cloneMessage(value, transfers = []) {
    return graph(value, transfers, false, data => restore(data, false));
  }
  host.cloneMessage = cloneMessage;
  const instance = { encode, decode, cloneMessage, prepare };
  weakSet(instances, host, instance);
  return instance;
}

// Snapshot a blob worker at construction, before a synchronous revocation.
// The existing registry still owns fetch and object URL semantics.
export function scriptBlobs(host) {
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
