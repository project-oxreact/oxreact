// SPDX-License-Identifier: MIT
// WebDriver input actions for testdriver.js, performed outside the page.
//
// `testdriver-vendor.js` queues `click`, `send_keys` and `action_sequence`
// requests; `InputDispatcher` turns them into pointer, key and wheel input on
// a backend: the Chrome DevTools Protocol in Chromium, or test-control input
// in the native runtime. It follows WebDriver's actions model: one tick at a
// time, each tick as long as its longest pause or move, input state kept
// across requests until the case ends.

import { setTimeout as sleep } from "node:timers/promises";

import { keyToCode } from "../../compat/src/oxreact-driver.mjs";

// WebDriver's normalised key values for the private-use code points
// (https://w3c.github.io/webdriver/#keyboard-actions), with their codes.
const SPECIAL_KEYS = {
  "": ["Unidentified", ""],
  "": ["Cancel", "Abort"],
  "": ["Help", "Help"],
  "": ["Backspace", "Backspace"],
  "": ["Tab", "Tab"],
  "": ["Clear", "NumpadClear"],
  "": ["Enter", "Enter"],
  "": ["Enter", "NumpadEnter"],
  "": ["Shift", "ShiftLeft"],
  "": ["Control", "ControlLeft"],
  "": ["Alt", "AltLeft"],
  "": ["Pause", "Pause"],
  "": ["Escape", "Escape"],
  "": [" ", "Space"],
  "": ["PageUp", "PageUp"],
  "": ["PageDown", "PageDown"],
  "": ["End", "End"],
  "": ["Home", "Home"],
  "": ["ArrowLeft", "ArrowLeft"],
  "": ["ArrowUp", "ArrowUp"],
  "": ["ArrowRight", "ArrowRight"],
  "": ["ArrowDown", "ArrowDown"],
  "": ["Insert", "Insert"],
  "": ["Delete", "Delete"],
  "": [";", "Semicolon"],
  "": ["=", "Equal"],
  "": ["0", "Numpad0"],
  "": ["1", "Numpad1"],
  "": ["2", "Numpad2"],
  "": ["3", "Numpad3"],
  "": ["4", "Numpad4"],
  "": ["5", "Numpad5"],
  "": ["6", "Numpad6"],
  "": ["7", "Numpad7"],
  "": ["8", "Numpad8"],
  "": ["9", "Numpad9"],
  "": ["*", "NumpadMultiply"],
  "": ["+", "NumpadAdd"],
  "": [",", "NumpadComma"],
  "": ["-", "NumpadSubtract"],
  "": [".", "NumpadDecimal"],
  "": ["/", "NumpadDivide"],
  "": ["F1", "F1"],
  "": ["F2", "F2"],
  "": ["F3", "F3"],
  "": ["F4", "F4"],
  "": ["F5", "F5"],
  "": ["F6", "F6"],
  "": ["F7", "F7"],
  "": ["F8", "F8"],
  "": ["F9", "F9"],
  "": ["F10", "F10"],
  "": ["F11", "F11"],
  "": ["F12", "F12"],
  "": ["Meta", "MetaLeft"],
  "": ["ZenkakuHankaku", "Lang1"],
  "": ["Shift", "ShiftRight"],
  "": ["Control", "ControlRight"],
  "": ["Alt", "AltRight"],
  "": ["Meta", "MetaRight"],
  "": ["PageUp", "Numpad9"],
  "": ["PageDown", "Numpad3"],
  "": ["End", "Numpad1"],
  "": ["Home", "Numpad7"],
  "": ["ArrowLeft", "Numpad4"],
  "": ["ArrowUp", "Numpad8"],
  "": ["ArrowRight", "Numpad6"],
  "": ["ArrowDown", "Numpad2"],
  "": ["Insert", "Numpad0"],
  "": ["Delete", "NumpadDecimal"],
};

const MODIFIER_KEYS = { Shift: "shift", Control: "ctrl", Alt: "alt", Meta: "meta" };

// WebDriver's shifted characters on a US layout.
const SHIFTED = {
  "`": "~", 1: "!", 2: "@", 3: "#", 4: "$", 5: "%", 6: "^", 7: "&", 8: "*", 9: "(", 0: ")",
  "-": "_", "=": "+", "[": "{", "]": "}", "\\": "|", ";": ":", "'": '"', ",": "<", ".": ">", "/": "?",
};

// WebDriver button numbers to `buttons` bits: left, middle, right, back, forward.
const BUTTON_BITS = [1, 4, 2, 8, 16];

const DOUBLE_CLICK_MS = 500;
const DOUBLE_CLICK_DISTANCE = 4;
const MOVE_STEP_MS = 16;

/** A WebDriver key value as `{ key, code, location }`. */
export function describeKey(value, shift = false) {
  const special = SPECIAL_KEYS[value];
  if (special) {
    const [key, code] = special;
    let location = 0;
    if (code.startsWith("Numpad")) location = 3;
    else if (/^(Shift|Control|Alt|Meta)Left$/.test(code)) location = 1;
    else if (/^(Shift|Control|Alt|Meta)Right$/.test(code)) location = 2;
    return { key, code, location, special: true };
  }
  let key = value;
  if (shift && key.length === 1) {
    if (key >= "a" && key <= "z") key = key.toUpperCase();
    else if (Object.hasOwn(SHIFTED, key)) key = SHIFTED[key];
  }
  return { key, code: keyToCode(value), location: 0, special: false };
}

function buttonsOf(pressed) {
  let bits = 0;
  for (const button of pressed) bits |= BUTTON_BITS[button] ?? 0;
  return bits;
}

class PointerState {
  constructor(pointerType, id) {
    this.type = pointerType;
    this.id = id;
    this.x = 0;
    this.y = 0;
    this.pressed = new Set();
    this.props = {};
  }
}

/**
 * Performs testdriver requests against a backend with `pointer`, `key` and
 * `wheel` methods. One dispatcher lives for one test file.
 */
export class InputDispatcher {
  constructor(backend) {
    this.backend = backend;
    this.pointers = new Map();
    this.pressedKeys = new Map();
    this.lastClick = null;
    this.nextTouchId = 0;
  }

  modifiers() {
    const state = { shift: false, ctrl: false, alt: false, meta: false };
    for (const { key } of this.pressedKeys.values()) {
      const name = MODIFIER_KEYS[key];
      if (name) state[name] = true;
    }
    return state;
  }

  async perform(request) {
    // Input lands on what is on screen: let the backend present the page's
    // current state before the first event of a request is hit-tested.
    await this.backend.settle?.();
    switch (request.command) {
      case "click":
        return this.click(request.x, request.y);
      case "keys":
        return this.sendKeys(request.keys);
      case "actions":
        return this.actions(request.actions);
      default:
        throw new Error(`unknown testdriver command ${request.command}`);
    }
  }

  // WebDriver's Element Click: a left-button click at the element's centre.
  async click(x, y) {
    await this.actions([
      {
        type: "pointer",
        id: "__click",
        parameters: { pointerType: "mouse" },
        actions: [
          { type: "pointerMove", x, y, origin: "viewport" },
          { type: "pointerDown", button: 0 },
          { type: "pointerUp", button: 0 },
        ],
      },
    ]);
  }

  // WebDriver's Element Send Keys: modifiers stay down until NULL or the end.
  async sendKeys(text) {
    const sticky = [];
    for (const value of text) {
      if (value === "") {
        for (const held of sticky.splice(0)) await this.keyUp("__keys", held);
        continue;
      }
      const description = describeKey(value);
      if (MODIFIER_KEYS[description.key]) {
        if (!sticky.includes(value)) {
          sticky.push(value);
          await this.keyDown("__keys", value);
        }
        continue;
      }
      await this.keyDown("__keys", value);
      await this.keyUp("__keys", value);
    }
    for (const held of sticky.reverse()) await this.keyUp("__keys", held);
  }

  async keyDown(source, value) {
    const description = describeKey(value, this.modifiers().shift);
    this.pressedKeys.set(`${source}:${value}`, description);
    const modifiers = this.modifiers();
    await this.backend.key({ kind: "down", ...description, modifiers });
  }

  async keyUp(source, value) {
    const id = `${source}:${value}`;
    const description = this.pressedKeys.get(id) ?? describeKey(value, this.modifiers().shift);
    this.pressedKeys.delete(id);
    await this.backend.key({ kind: "up", ...description, modifiers: this.modifiers() });
  }

  pointer(source) {
    let state = this.pointers.get(source.id);
    const type = source.parameters?.pointerType ?? "mouse";
    if (state === undefined) {
      state = new PointerState(type, type === "touch" ? this.nextTouchId++ : 1);
      this.pointers.set(source.id, state);
    }
    return state;
  }

  touches() {
    return [...this.pointers.values()].filter((p) => p.type === "touch" && p.pressed.size > 0);
  }

  async pointerEvent(state, kind, button) {
    const modifiers = this.modifiers();
    const base = {
      kind,
      pointerType: state.type,
      pointerId: state.id,
      x: state.x,
      y: state.y,
      button,
      buttons: buttonsOf(state.pressed),
      modifiers,
      ...state.props,
    };
    if (state.type === "touch") {
      base.touches = this.touches().map((p) => ({ id: p.id, x: p.x, y: p.y, ...p.props }));
    }
    if (kind === "down" && state.type !== "touch") {
      const now = Date.now();
      const last = this.lastClick;
      const repeat =
        last &&
        last.button === button &&
        last.type === state.type &&
        now - last.time <= DOUBLE_CLICK_MS &&
        Math.abs(last.x - state.x) <= DOUBLE_CLICK_DISTANCE &&
        Math.abs(last.y - state.y) <= DOUBLE_CLICK_DISTANCE;
      const count = repeat ? last.count + 1 : 1;
      this.lastClick = { button, type: state.type, time: now, x: state.x, y: state.y, count };
      base.clickCount = count;
    } else if (kind === "up" && state.type !== "touch") {
      base.clickCount = this.lastClick?.button === button ? this.lastClick.count : 1;
    }
    await this.backend.pointer(base);
  }

  async pointerAction(source, action) {
    const state = this.pointer(source);
    const props = {};
    for (const name of ["width", "height", "pressure", "tangentialPressure", "tiltX", "tiltY", "twist", "altitudeAngle", "azimuthAngle"]) {
      if (action[name] !== undefined) props[name] = action[name];
    }
    if (action.type === "pointerDown") {
      state.props = { ...state.props, ...props };
      state.pressed.add(action.button ?? 0);
      await this.pointerEvent(state, "down", action.button ?? 0);
    } else if (action.type === "pointerUp") {
      state.pressed.delete(action.button ?? 0);
      await this.pointerEvent(state, "up", action.button ?? 0);
      if (state.type === "touch") state.props = {};
    } else if (action.type === "pointerMove") {
      let x = action.x ?? 0;
      let y = action.y ?? 0;
      if (action.origin === "pointer") {
        x += state.x;
        y += state.y;
      }
      const duration = action.duration ?? 0;
      const steps = Math.max(1, Math.round(duration / MOVE_STEP_MS));
      const fromX = state.x;
      const fromY = state.y;
      state.props = { ...state.props, ...props };
      for (let i = 1; i <= steps; i++) {
        state.x = fromX + ((x - fromX) * i) / steps;
        state.y = fromY + ((y - fromY) * i) / steps;
        if (i === steps) {
          state.x = x;
          state.y = y;
        }
        await this.pointerEvent(state, "move", -1);
        if (i < steps) await sleep(duration / steps);
      }
    } else if (action.type !== "pause") {
      throw new Error(`unsupported pointer action ${action.type}`);
    }
  }

  async actions(sources) {
    const ticks = Math.max(0, ...sources.map((source) => source.actions.length));
    for (let tick = 0; tick < ticks; tick++) {
      const started = Date.now();
      let duration = 0;
      for (const source of sources) {
        const action = source.actions[tick];
        if (action === undefined) continue;
        if (action.type === "pause") {
          duration = Math.max(duration, action.duration ?? 0);
          continue;
        }
        if (source.type === "key") {
          if (action.type === "keyDown") await this.keyDown(source.id, action.value);
          else if (action.type === "keyUp") await this.keyUp(source.id, action.value);
          else throw new Error(`unsupported key action ${action.type}`);
        } else if (source.type === "pointer") {
          duration = Math.max(duration, action.duration ?? 0);
          await this.pointerAction(source, action);
        } else if (source.type === "wheel") {
          if (action.type !== "scroll") throw new Error(`unsupported wheel action ${action.type}`);
          duration = Math.max(duration, action.duration ?? 0);
          await this.backend.wheel({
            x: action.x ?? 0,
            y: action.y ?? 0,
            dx: action.deltaX ?? 0,
            dy: action.deltaY ?? 0,
            modifiers: this.modifiers(),
          });
        } else {
          throw new Error(`unsupported input source ${source.type}`);
        }
      }
      const remaining = duration - (Date.now() - started);
      if (remaining > 0) await sleep(remaining);
    }
  }

  /** WebDriver's Release Actions: lift every pressed button and key. */
  async releaseAll() {
    for (const [source, state] of this.pointers) {
      for (const button of [...state.pressed].reverse()) {
        await this.pointerAction({ id: source, parameters: { pointerType: state.type } }, { type: "pointerUp", button });
      }
    }
    for (const id of [...this.pressedKeys.keys()].reverse()) {
      const separator = id.indexOf(":");
      await this.keyUp(id.slice(0, separator), id.slice(separator + 1));
    }
  }
}

const CDP_BUTTONS = ["left", "middle", "right", "back", "forward"];

function cdpModifiers({ alt, ctrl, meta, shift }) {
  return (alt ? 1 : 0) | (ctrl ? 2 : 0) | (meta ? 4 : 0) | (shift ? 8 : 0);
}

/** Chromium backend: CDP Input for pointers and wheels, Playwright for keys. */
export function chromiumBackend(page, cdp) {
  return {
    async pointer(event) {
      const modifiers = cdpModifiers(event.modifiers);
      if (event.pointerType === "touch") {
        const touchPoints = event.touches.map((touch) => ({
          x: touch.x,
          y: touch.y,
          id: touch.id,
          radiusX: (touch.width ?? 1) / 2,
          radiusY: (touch.height ?? 1) / 2,
          force: touch.pressure ?? 0.5,
          ...(touch.tiltX !== undefined ? { tiltX: touch.tiltX } : {}),
          ...(touch.tiltY !== undefined ? { tiltY: touch.tiltY } : {}),
          ...(touch.twist !== undefined ? { twist: touch.twist } : {}),
        }));
        let type = "touchMove";
        if (event.kind === "down") type = "touchStart";
        else if (event.kind === "up") type = touchPoints.length === 0 ? "touchEnd" : "touchMove";
        if (event.kind === "move" && touchPoints.length === 0) return;
        await cdp.send("Input.dispatchTouchEvent", { type, touchPoints, modifiers });
        // Pace single-finger swipes so their momentum does not carry into
        // the next gesture. Send a multi-finger gesture's contact moves
        // together so Chromium does not interpret them as separate motions.
        if (event.kind === "move" && touchPoints.length === 1) await sleep(MOVE_STEP_MS);
        return;
      }
      const type = { down: "mousePressed", up: "mouseReleased", move: "mouseMoved" }[event.kind];
      const params = {
        type,
        x: event.x,
        y: event.y,
        modifiers,
        buttons: event.buttons,
        button: event.kind === "move" ? "none" : CDP_BUTTONS[event.button] ?? "none",
        pointerType: event.pointerType,
      };
      if (event.clickCount !== undefined) params.clickCount = event.clickCount;
      if (event.pointerType === "pen") {
        if (event.pressure !== undefined) params.force = event.pressure;
        if (event.tangentialPressure !== undefined) params.tangentialPressure = event.tangentialPressure;
        if (event.tiltX !== undefined) params.tiltX = event.tiltX;
        if (event.tiltY !== undefined) params.tiltY = event.tiltY;
        if (event.twist !== undefined) params.twist = event.twist;
      }
      await cdp.send("Input.dispatchMouseEvent", params);
      // On macOS headless Chromium, sending mouseMoved immediately after
      // mousePressed in the same frame can drop pending pointer capture set
      // during pointerdown. Yield one animation frame after a press so the
      // capture state settles before subsequent moves arrive.
      if (event.kind === "down") {
        await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(resolve)));
      }
    },
    async key(event) {
      // Playwright's US layout knows codes, so the code picks the physical key
      // and the location; a plain character goes through as itself.
      const name = event.special ? event.code : event.key;
      if (event.kind === "down") await page.keyboard.down(name);
      else await page.keyboard.up(name);
    },
    async wheel(event) {
      await cdp.send("Input.dispatchMouseEvent", {
        type: "mouseWheel",
        x: event.x,
        y: event.y,
        deltaX: event.dx,
        deltaY: event.dy,
        modifiers: cdpModifiers(event.modifiers),
      });
    },
  };
}

function nativeModifiers({ shift, ctrl, alt, meta }) {
  return (shift ? 1 : 0) | (ctrl ? 2 : 0) | (alt ? 4 : 0) | (meta ? 8 : 0);
}

/**
 * Native backend: the runtime's test-control input, which has a mouse only.
 * The runtime hit-tests against its last presented frame, so each request
 * first waits for a frame committed after the page's latest changes.
 */
export function nativeBackend(driver) {
  return {
    async settle() {
      await driver.nextPresented();
    },
    async pointer(event) {
      if (event.pointerType !== "mouse") {
        throw new Error(`test-control input has no ${event.pointerType} pointer`);
      }
      const params = {
        kind: event.kind,
        x: event.x,
        y: event.y,
        button: Math.max(0, event.button),
        buttons: event.buttons,
        modifiers: nativeModifiers(event.modifiers),
        pointerId: event.pointerId,
      };
      if (event.kind !== "move" && event.clickCount !== undefined) params.clickCount = event.clickCount;
      await driver.request("input.pointer", params);
    },
    async key(event) {
      const modifiers = nativeModifiers(event.modifiers);
      const printable = [...event.key].length === 1 && !event.modifiers.ctrl && !event.modifiers.alt && !event.modifiers.meta;
      await driver.request("input.key", {
        kind: event.kind,
        key: event.key,
        code: event.code,
        ...(event.kind === "down" && printable ? { text: event.key } : {}),
        modifiers,
      });
    },
    async wheel(event) {
      await driver.request("input.wheel", {
        x: event.x,
        y: event.y,
        dx: event.dx,
        dy: event.dy,
        modifiers: nativeModifiers(event.modifiers),
      });
    },
  };
}
