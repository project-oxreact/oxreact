// SPDX-License-Identifier: MIT
import fs from "node:fs";
import path from "node:path";

// The Playwright click may resolve after the first paint. Subscribe before
// dispatch and capture DOM in the first rAF requested by the input listener.
// CDP frame timestamps and performance.timeOrigin are both epoch-based.
export async function observeChromiumInput(page, cdp, event, config, dispatch, timeoutMs, platform = process.platform) {
  const frames = [];
  let wake;
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error("Timed out observing first input frame")), timeoutMs);
  });
  const receive = ({ sessionId, data, metadata }) => {
    cdp.send("Page.screencastFrameAck", { sessionId }).catch(() => {});
    frames.push({ at: metadata.timestamp * 1000, data });
    wake?.();
  };
  const waitFrame = async () => {
    if (!frames.length) await new Promise((resolve) => { wake = resolve; });
    return frames.shift();
  };
  let observation;
  let subscribed = false;
  async function capture() {
    if (config.screenshot) {
      if (platform === "darwin") {
        // On macOS the screencast surface can be shorter than the emulated
        // viewport by the toolbar height. Set the actual content size in
        // DIP before subscribing, while the input is still undispatched.
        const { width, height } = page.viewportSize();
        const { windowId } = await cdp.send("Browser.getWindowForTarget");
        await cdp.send("Browser.setContentsSize", { windowId, width, height });
      }
      cdp.on("Page.screencastFrame", receive);
      subscribed = true;
      await cdp.send("Page.startScreencast", { format: "png", everyNthFrame: 1 });
      await waitFrame(); // Initial image, before the input.
    }
    observation = await page.evaluateHandle(({ event, expression }) => ({
      result: new Promise((resolve, reject) => {
        window.addEventListener(event, () => {
          const inputAt = performance.timeOrigin + performance.now();
          requestAnimationFrame(() => {
            try {
              const value = expression ? (0, eval)(expression) : null;
              resolve({ inputAt, animationAt: performance.timeOrigin + performance.now(), value });
            } catch (error) {
              reject(error);
            }
          });
        }, { capture: true, once: true });
      }),
    }), { event, expression: config.eval });
    await dispatch();
    const { inputAt, animationAt, value } = await observation.evaluate(({ result }) => result);
    let at = animationAt;
    if (config.screenshot) {
      // Ignore only images timestamped before the input. Never search for an
      // image matching the expected banner colour or state.
      let frame = await waitFrame();
      while (frame.at < inputAt) frame = await waitFrame();
      at = frame.at;
      fs.mkdirSync(path.dirname(config.screenshot), { recursive: true });
      fs.writeFileSync(config.screenshot, Buffer.from(frame.data, "base64"));
    }
    return { at, latencyMs: at - inputAt, value: value ?? null };
  }
  try {
    return await Promise.race([capture(), timeout]);
  } finally {
    clearTimeout(timer);
    if (subscribed) {
      cdp.off("Page.screencastFrame", receive);
      await cdp.send("Page.stopScreencast");
    }
    await observation?.dispose();
  }
}
