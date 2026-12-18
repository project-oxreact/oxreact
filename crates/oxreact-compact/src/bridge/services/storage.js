// SPDX-License-Identifier: MIT
// Keep UTF-16 code units intact, including unpaired surrogates. The host's
// storage format is arrays of units, shared with the reference runtime.
((host, initial, persist) => {
  const text = units => {
    let out = "";
    for (let i = 0; i < units.length; i += 4096) {
      out += String.fromCharCode(...units.slice(i, i + 4096));
    }
    return out;
  };
  const units = value => {
    if (value === null) return null;
    const data = [];
    for (let i = 0; i < value.length; i++) data.push(value.charCodeAt(i));
    return data;
  };
  const entries = new Map(initial.map(([k, v]) => [text(k), text(v)]));
  const pending = [];
  host.storageEntries = () => [...entries];
  host.storageCommit = (key, value) => {
    if (key === null) entries.clear();
    else if (value === null) entries.delete(key);
    else entries.set(key, value);
    if (persist) pending.push([key, value]);
    return true;
  };
  host.storageFlush = () => {
    if (pending.length) {
      persist(JSON.stringify(pending.map(([k, v]) => [units(k), units(v)])));
      pending.length = 0;
    }
    return true;
  };
})
