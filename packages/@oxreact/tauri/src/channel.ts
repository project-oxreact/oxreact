// SPDX-License-Identifier: MIT
type Deliver = (id: number, data: unknown) => void;

/** The guest gives invoke a Channel object. Serialized IPC uses __CHANNEL__:id. */
export function channelSink(handler: unknown, deliver: Deliver) {
  const value = typeof handler === "string" ? /^__CHANNEL__:(\d+)$/.exec(handler)?.[1]
    : (handler as {id?: unknown} | null)?.id;
  const id = Number(value);
  if (!Number.isSafeInteger(id) || id <= 0) throw new TypeError("Expected a Tauri Channel");
  let index = 0;
  let ended = false;
  return {
    send(message: unknown) {
      if (!ended) deliver(id, {index: index++, message});
    },
    end() {
      if (!ended) {
        ended = true;
        deliver(id, {index, end: true});
      }
    },
  };
}
