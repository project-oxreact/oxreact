// SPDX-License-Identifier: MIT
// Keep UTF-16 code units intact, including unpaired surrogates. Revisioned
// snapshots are read synchronously. Notifications are separate posted tasks.
((host, read, edit, flush, drain) => {
  const wellFormed = Function.call.bind(String.prototype.isWellFormed);
  const text = units => {
    if (units === null || typeof units === "string") return units;
    let out = "";
    for (let i = 0; i < units.length; i += 4096) {
      out += String.fromCharCode(...units.slice(i, i + 4096));
    }
    return out;
  };
  const units = value => {
    if (value === null || wellFormed(value)) return value;
    const data = [];
    for (let i = 0; i < value.length; i++) data.push(value.charCodeAt(i));
    return data;
  };
  const watches = new Map();
  const revisions = [-1, -1];
  const snapshots = [[], []];
  host.storageEntries = (session = false) => {
    const index = Number(session);
    const update = read(session, revisions[index]);
    if (update === undefined) return undefined;
    if (update !== null) {
      snapshots[index] = update[1].map(([k, v]) => [text(k), text(v)]);
      revisions[index] = update[0];
    }
    return snapshots[index].slice();
  };
  host.storageCommit = (key, value, url = "", session = false) =>
    edit(session, units(key), units(value), url);
  host.storageFlush = flush;
  host.storageWatch = (session, callback) => watches.set(session, callback);
  host.deliverStorage = () => {
    for (const [session, key, old, value, url] of drain()) {
      const callback = watches.get(session);
      if (callback) host.postTask(() => callback("storage", [text(key), text(old), text(value), url]));
    }
  };
})
