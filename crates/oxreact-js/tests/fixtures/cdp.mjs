// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { once } from "node:events";

export class Client {
  constructor(url) {
    this.socket = new WebSocket(url);
    this.pending = [];
    this.events = [];
    this.ids = 0;
    this.closed = once(this.socket, "close");
    this.socket.onclose = () => {
      for (const waiter of this.pending.splice(0)) waiter.reject(new Error("debugger disconnected"));
    };
    this.socket.onmessage = ({ data }) => {
      const message = JSON.parse(data);
      const index = this.pending.findIndex(waiter => waiter.matches(message));
      if (index < 0) this.events.push(message);
      else this.pending.splice(index, 1)[0].resolve(message);
    };
  }
  static async open(url) {
    const client = new Client(url);
    await once(client.socket, "open");
    return client;
  }
  next(matches) {
    const index = this.events.findIndex(matches);
    if (index >= 0) return Promise.resolve(this.events.splice(index, 1)[0]);
    if (this.socket.readyState === WebSocket.CLOSED) throw new Error("debugger disconnected");
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending = this.pending.filter(entry => entry !== waiter);
        reject(new Error("timed out waiting for a debugger message"));
      }, 10_000);
      const waiter = {
        matches,
        resolve(message) { clearTimeout(timer); resolve(message); },
        reject(error) { clearTimeout(timer); reject(error); },
      };
      this.pending.push(waiter);
    });
  }
  async call(method, params = {}) {
    const id = ++this.ids;
    this.socket.send(JSON.stringify({ id, method, params }));
    const message = await this.next(m => m.id === id);
    if (message.error) throw Error(method + ": " + JSON.stringify(message.error));
    return message.result;
  }
  async event(method, predicate = () => true) {
    return (await this.next(m => m.method === method && predicate(m.params))).params;
  }
  async eval(expression, contextId) {
    const { result, exceptionDetails } = await this.call("Runtime.evaluate", { expression, contextId, returnByValue: true });
    assert.equal(exceptionDetails, undefined, result.description);
    return result.value;
  }
}
