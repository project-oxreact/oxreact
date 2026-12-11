// SPDX-License-Identifier: MIT
// A scripted React DevTools frontend: a WebSocket server that speaks the
// backend's `{ event, payload }` protocol, decodes its `operations` into a
// component tree, and sends the requests the real UI sends. The real
// frontend (`react-devtools`, an Electron app) is used only for the live
// check, because its Store is internal to the bundle and its UI needs a
// window.

import net from "node:net";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const WebSocket = require("ws");

// Operation codes and element types, as react-devtools-core 8 defines them.
const OP_ADD = 1;
const OP_REMOVE = 2;
const OP_REORDER_CHILDREN = 3;
const OP_UPDATE_TREE_BASE_DURATION = 4;
const OP_UPDATE_ERRORS_OR_WARNINGS = 5;
const OP_SET_SUBTREE_MODE = 7;
const OP_SUSPENSE_ADD = 8;
const OP_SUSPENSE_REMOVE = 9;
const OP_SUSPENSE_REORDER_CHILDREN = 10;
const OP_SUSPENSE_RESIZE = 11;
const OP_SUSPENSE_SUSPENDERS = 12;
const OP_APPLIED_ACTIVITY_SLICE_CHANGE = 13;
const TYPE_ROOT = 11;

export const ElementType = {
  class: 1,
  context: 2,
  function: 5,
  forwardRef: 6,
  host: 7,
  memo: 8,
  other: 9,
  profiler: 10,
  root: 11,
  suspense: 12,
};

export const sleep = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds));

export function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

function decodeString(numbers) {
  let text = "";
  for (const code of numbers) text += String.fromCodePoint(code);
  return text;
}

/** Applies one `operations` array to `elements` (id -> element), as the Store does. */
export function applyOperations(operations, elements, roots) {
  const rendererID = operations[0];
  const rootID = operations[1];
  let i = 2;
  const strings = [null];
  const tableEnd = i + 1 + operations[i];
  i += 1;
  while (i < tableEnd) {
    const length = operations[i++];
    strings.push(decodeString(operations.slice(i, i + length)));
    i += length;
  }
  while (i < operations.length) {
    switch (operations[i]) {
      case OP_ADD: {
        const id = operations[i + 1];
        const type = operations[i + 2];
        i += 3;
        if (type === TYPE_ROOT) {
          i += 4;
          elements.set(id, { id, type, rendererID, parent: null, name: null, key: null, children: [] });
          roots.add(id);
        } else {
          const parent = operations[i];
          const name = strings[operations[i + 2]];
          const key = strings[operations[i + 3]];
          i += 5;
          const element = { id, type, rendererID, parent, name, key, children: [] };
          elements.set(id, element);
          elements.get(parent)?.children.push(id);
        }
        break;
      }
      case OP_REMOVE: {
        const count = operations[i + 1];
        i += 2;
        for (let n = 0; n < count; n++) {
          const id = operations[i++];
          const element = elements.get(id);
          const parent = elements.get(element?.parent);
          if (parent) parent.children = parent.children.filter((child) => child !== id);
          elements.delete(id);
          roots.delete(id);
        }
        break;
      }
      case OP_REORDER_CHILDREN: {
        const id = operations[i + 1];
        const count = operations[i + 2];
        i += 3;
        const element = elements.get(id);
        if (element) element.children = operations.slice(i, i + count);
        i += count;
        break;
      }
      case OP_UPDATE_TREE_BASE_DURATION:
        i += 3;
        break;
      case OP_UPDATE_ERRORS_OR_WARNINGS:
        i += 4;
        break;
      case OP_SET_SUBTREE_MODE:
        i += 3;
        break;
      case OP_SUSPENSE_ADD: {
        const rects = operations[i + 5];
        i += 6 + (rects === -1 ? 0 : rects * 4);
        break;
      }
      case OP_SUSPENSE_REMOVE:
        i += 2 + operations[i + 1];
        break;
      case OP_SUSPENSE_REORDER_CHILDREN:
        i += 3 + operations[i + 2];
        break;
      case OP_SUSPENSE_RESIZE: {
        const rects = operations[i + 2];
        i += 3 + (rects === -1 ? 0 : rects * 4);
        break;
      }
      case OP_SUSPENSE_SUSPENDERS: {
        i += 1;
        const changes = operations[i++];
        for (let n = 0; n < changes; n++) {
          i += 4;
          i += 1 + operations[i];
        }
        break;
      }
      case OP_APPLIED_ACTIVITY_SLICE_CHANGE:
        i += 2;
        break;
      default:
        throw new Error(`unsupported DevTools operation ${operations[i]} at ${i}`);
    }
  }
  return rootID;
}

/** The tree below `id` as nested `[name, ...children]` arrays; composites only. */
export function outline(elements, id) {
  const element = elements.get(id);
  const children = element.children.map((child) => outline(elements, child));
  return element.type === TYPE_ROOT ? children : [element.name, ...children];
}

export class Frontend {
  #server;
  #socket = null;
  #waiters = [];
  #requestID = 1;
  /** Every message the backend sent, in order. */
  events = [];
  elements = new Map();
  roots = new Set();
  connections = 0;

  static async listen({ port = 0, host = "127.0.0.1" } = {}) {
    const frontend = new Frontend();
    const chosen = port || (await freePort());
    await new Promise((resolve, reject) => {
      frontend.#server = new WebSocket.Server({ host, port: chosen });
      frontend.#server.once("listening", resolve);
      frontend.#server.once("error", reject);
    });
    frontend.port = chosen;
    frontend.host = host;
    frontend.#server.on("connection", (socket) => {
      frontend.connections += 1;
      // The standalone frontend keeps one backend at a time, closing the older.
      frontend.#socket?.close();
      frontend.#socket = socket;
      socket.on("message", (data) => frontend.#receive(JSON.parse(String(data))));
    });
    return frontend;
  }

  #receive(message) {
    this.events.push(message);
    if (message.event === "operations") {
      applyOperations(message.payload, this.elements, this.roots);
    }
    this.#waiters = this.#waiters.filter((waiter) => !waiter.test(message));
  }

  get connected() {
    return this.#socket?.readyState === WebSocket.OPEN;
  }

  send(event, payload) {
    if (!this.connected) throw new Error("no DevTools backend is connected");
    this.#socket.send(JSON.stringify({ event, payload }));
  }

  /** Resolves with the next message (from now on) for which `match` holds. */
  next(event, match = () => true, { timeout = 15_000, from = this.events.length } = {}) {
    const found = this.events.slice(from).find((message) => message.event === event && match(message.payload));
    if (found) return Promise.resolve(found.payload);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.#waiters = this.#waiters.filter((waiter) => waiter !== entry);
        reject(new Error(`timed out waiting for ${event} (saw ${this.events.slice(from).map((m) => m.event).join(", ") || "nothing"})`));
      }, timeout);
      const entry = {
        test: (message) => {
          if (message.event !== event || !match(message.payload)) return false;
          clearTimeout(timer);
          resolve(message.payload);
          return true;
        },
      };
      this.#waiters.push(entry);
    });
  }

  /** Waits until the backend has connected and sent the first tree. */
  async ready(timeout = 30_000) {
    await this.next("operations", () => true, { timeout, from: 0 });
  }

  /** The first element named `name`, composites only. */
  find(name) {
    for (const element of this.elements.values()) if (element.name === name) return element;
    return undefined;
  }

  findAll(name) {
    return [...this.elements.values()].filter((element) => element.name === name);
  }

  outline() {
    return [...this.roots].map((root) => outline(this.elements, root)).flat();
  }

  /** `inspectElement` and the full `inspectedElement` answer, like the Components tab. */
  async inspect(element, path = null) {
    const requestID = this.#requestID++;
    const answer = this.next("inspectedElement", (payload) => payload.responseID === requestID && payload.id === element.id);
    this.send("inspectElement", { forceFullData: true, id: element.id, path, rendererID: element.rendererID, requestID });
    return answer;
  }

  async close() {
    this.#socket?.close();
    await new Promise((resolve) => this.#server.close(resolve));
  }
}
