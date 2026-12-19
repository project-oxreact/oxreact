// SPDX-License-Identifier: MIT
((host, collect, live) => {
  const pending = new Map();
  host.inputResult = (id, prevented) => {
    if (!pending.has(id)) throw new Error("Unexpected input acknowledgement");
    pending.set(id, prevented);
  };
  host.bindInput = input => {
    host.dispatchInput = message => {
      const id = message.id;
      if (pending.has(id)) throw new Error("Duplicate input id");
      pending.set(id, undefined);
      try {
        input(message);
        const result = pending.get(id);
        if (typeof result !== "boolean") throw new Error("Missing input acknowledgement");
        return result;
      } finally {
        pending.delete(id);
      }
    };
    if (input.performAccessibility) host.performAccessibility = input.performAccessibility;
    host.capturesPointer = input.capturesPointer;
  };
  host.bindDelivery = (dom, document, {scroll, media, observers, fonts, network, native, platform}) => {
    if (native) host.dispatchMenu = id => native(["menu", id]);
    host.dispatchWindowState = (focused, visible) => dom.dispatchWindowState(document, focused, visible);
    let epoch;
    host.deliver = () => {
      if (!live()) return;
      host.beginDelivery();
      host.deliverStorage();
      if (native && host.deliverNative) host.deliverNative(native);
      if (platform && host.platformDrain) for (const reply of host.platformDrain()) platform(...reply);
      if (network) for (const packet of host.networkDrain()) network.dispatch(packet);
      let depth = 0;
      for (;;) {
        if (!live()) return;
        dom.flushDocument(document);
        const data = collect(depth);
        if (epoch !== data.epoch) {
          epoch = data.epoch;
          media();
        }
        scroll.sync(data.scroll);
        scroll.dispatch();
        if (!live()) return;
        for (const event of data.animations) dom.dispatchAnimationEvent(document, event);
        for (const face of data.started) fonts(face);
        for (const result of data.finished) fonts(...result);
        for (const result of data.images) host.postTask(() => dom.dispatchImageResult(document, ...result));
        if (data.resize.length === 0) {
          if (data.skipped) host.logError("ResizeObserver loop completed with undelivered notifications.");
          observers.queueIntersection(data.intersection);
          break;
        }
        observers.deliverResize(data.resize);
        if (data.next <= depth) throw new Error("Non-increasing ResizeObserver depth");
        depth = data.next;
      }
      if (live()) dom.flushDocument(document);
    };
  };
})
