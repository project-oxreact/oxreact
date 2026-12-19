// SPDX-License-Identifier: MIT
// The DOM treats serialized snapshots as opaque. Keep the same byte-array
// interface for both the persistent and in-memory paths.
import { installCodec } from "./workers/codec.js";

export function connect(host, load, save, inspect) {
  const { encode, decode } = installCodec(host, inspect);
  const { utf8Encode, utf8Decode } = host;
  const key = JSON.stringify; // Preserve unpaired UTF-16 surrogates in DB names.
  host.serializeValue = value => utf8Encode(encode(value));
  host.deserializeValue = bytes => decode(utf8Decode(bytes));
  host.idbRead = name => {
    const saved = load(key(name));
    if (!saved) return null;
    return [saved[0], saved[1] == null ? null : utf8Encode(saved[1])];
  };
  host.idbCommit = (name, revision, bytes) =>
    save(key(name), revision, bytes === null ? null : utf8Decode(bytes));
  let deadline;
  host.idbShutdownTimeRemaining = () => {
    deadline ??= host.now() + 250;
    return host.now() < deadline;
  };
}
