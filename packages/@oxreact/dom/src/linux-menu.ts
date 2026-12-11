// SPDX-License-Identifier: MIT
// Controller for the host-owned Linux menu document. All labels and shortcuts
// in a presentation are text. Only the host can resolve an activation.

import type { Document, Element, HTMLElement, Node } from "./document.js";
import type { KeyboardEvent, PointerEvent } from "./events.js";

type Item = {
  path: number[]; label?: string; mnemonic?: { key: string; offset: number };
  separator?: boolean; enabled?: boolean; checked?: boolean; accelerator?: string; submenu?: Item[];
};
type Presentation = { generation: string; items: Item[] };
type Action = { type: "active"; generation: string; active: boolean } |
  { type: "activate"; generation: string; path: number[] };
type Row = { item: Item; parent: Row | null; element: Element; mark?: Element; popup?: Element; children: Row[] };
type Bounds = { left: number; right: number; top: number; bottom: number; width: number; height: number };
type Box = Element & { getBoundingClientRect(): Bounds; scrollTop: number };
type Viewport = { innerWidth: number; innerHeight: number };

export function installLinuxMenu(document: Document, notify: (action: Action) => void) {
  const bar = document.createElement("div");
  bar.setAttribute("role", "menubar");
  bar.setAttribute("aria-label", "Application menu");
  bar.setAttribute("hidden", "");
  document.body!.append(bar);
  const byElement = new WeakMap<Element, Row>();
  let roots: Row[] = [];
  let generation: string | null = null;
  let current: Row | null = null;
  let open: Row[] = [];
  let pressed: number | null = null;
  let bareAlt = false;

  function span(parent: Element, name: string, text = ""): Element {
    const element = document.createElement("span");
    element.className = name;
    if (text) element.append(text);
    parent.append(element);
    return element;
  }

  function build(items: Item[], parent: Row | null, container: Element): Row[] {
    return items.map(item => {
      const element = document.createElement("div");
      container.append(element);
      const row: Row = { element, item, parent, children: [] };
      byElement.set(element, row);
      if (item.separator) {
        element.setAttribute("role", "separator");
        return row;
      }
      element.className = "item";
      element.setAttribute("role", item.checked === undefined ? "menuitem" : "menuitemcheckbox");
      element.setAttribute("aria-disabled", String(!item.enabled));
      if (item.enabled) element.setAttribute("tabindex", "-1");
      if (parent || item.checked !== undefined) {
        row.mark = span(element, "mark");
        row.mark.setAttribute("aria-hidden", "true");
      }
      updateCheck(row, item.checked);
      const label = item.label ?? "";
      element.setAttribute("aria-label", label);
      const text = span(element, "label");
      if (item.mnemonic) {
        const { offset, key } = item.mnemonic;
        text.append(label.slice(0, offset));
        const underline = document.createElement("u");
        underline.textContent = label.slice(offset, offset + key.length);
        text.append(underline, label.slice(offset + key.length));
      } else text.textContent = label;
      if (item.accelerator) span(element, "shortcut", item.accelerator);
      if (item.submenu) {
        element.setAttribute("aria-haspopup", "menu");
        element.setAttribute("aria-expanded", "false");
        if (parent) span(element, "shortcut", "▸").setAttribute("aria-hidden", "true");
        row.popup = document.createElement("div");
        row.popup.id = "popup-" + item.path.join("-");
        element.setAttribute("aria-controls", row.popup.id);
        row.popup.setAttribute("role", "menu");
        row.popup.setAttribute("aria-label", label);
        row.popup.setAttribute("hidden", "");
        document.body!.append(row.popup);
        row.children = build(item.submenu, row, row.popup);
      }
      return row;
    });
  }

  function updateCheck(row: Row, checked?: boolean): void {
    if (checked === undefined || row.item.checked === undefined) return;
    if (row.element.getAttribute("aria-checked") === String(checked)) return;
    row.element.setAttribute("aria-checked", String(checked));
    row.mark!.textContent = checked ? "✓" : "";
  }

  function position(owner: Row): void {
    const view = document.defaultView as unknown as Viewport;
    const anchor = (owner.element as Box).getBoundingClientRect();
    const popup = owner.popup as Box;
    const size = popup.getBoundingClientRect();
    let x = owner.parent ? anchor.right : anchor.left;
    if (owner.parent && x + size.width > view.innerWidth) x = anchor.left - size.width;
    let y = owner.parent ? anchor.top : anchor.bottom;
    if (!owner.parent && y + size.height > view.innerHeight && anchor.top >= size.height) y = anchor.top - size.height;
    popup.style.setProperty("left", Math.max(0, Math.min(x, view.innerWidth - size.width)) + "px");
    popup.style.setProperty("top", Math.max(0, Math.min(y, view.innerHeight - size.height)) + "px");
  }

  function select(row: Row | null, expand = false): void {
    const next: Row[] = [];
    for (let owner = expand && row?.popup ? row : row?.parent; owner; owner = owner.parent) next.unshift(owner);
    const wasActive = current !== null;
    const previous = current;
    const moved = current !== row;
    if (moved) {
      current?.element.classList.remove("current");
      row?.element.classList.add("current");
      current = row;
    }
    for (const owner of open) if (!next.includes(owner)) {
      owner.popup!.setAttribute("hidden", "");
      owner.element.setAttribute("aria-expanded", "false");
    }
    for (const owner of next) if (!open.includes(owner)) {
      owner.element.setAttribute("aria-expanded", "true");
      owner.popup!.removeAttribute("hidden");
      position(owner);
    }
    open = next;
    if (moved && row) (row.element as HTMLElement).focus({ preventScroll: true });
    else if (moved && previous) (previous.element as HTMLElement).blur();
    if (moved && row?.parent) {
      const popup = row.parent.popup as Box;
      const viewport = popup.getBoundingClientRect();
      const bounds = (row.element as Box).getBoundingClientRect();
      if (bounds.top < viewport.top) popup.scrollTop += bounds.top - viewport.top;
      else if (bounds.bottom > viewport.bottom) popup.scrollTop += bounds.bottom - viewport.bottom;
    }
    if (generation !== null && wasActive !== (row !== null)) notify({ type: "active", generation, active: row !== null });
  }

  function dismiss(): void {
    pressed = null;
    bareAlt = false;
    select(null);
  }

  function update(model: Presentation | null): void {
    if (model && model.generation === generation) {
      // Within an installed generation only check state changes. Keep the
      // actual nodes so pointer presses and open submenus survive the update.
      function refresh(rows: Row[], items: Item[]): void {
        rows.forEach((row, i) => {
          updateCheck(row, items[i].checked);
          if (items[i].submenu) refresh(row.children, items[i].submenu!);
        });
      }
      refresh(roots, model.items);
      return;
    }
    dismiss();
    document.body!.replaceChildren(bar);
    bar.replaceChildren();
    generation = model?.generation ?? null;
    roots = build(model?.items ?? [], null, bar);
    bar.toggleAttribute("hidden", roots.length === 0);
  }

  function enabled(rows: Row[]): Row[] { return rows.filter(row => row.item.enabled && !row.item.separator); }

  function enter(row: Row, last = false): void {
    if (!row.popup) { select(row); return; }
    const children = enabled(row.children);
    const child = last ? children.at(-1) : children[0];
    select(child ?? row, !child);
  }

  function choose(row: Row): void {
    if (!row.item.enabled) return;
    if (row.popup) { enter(row); return; }
    const original = generation!;
    dismiss();
    notify({ type: "activate", generation: original, path: row.item.path });
  }

  function sibling(row: Row, delta: number): Row {
    const rows = enabled(row.parent?.children ?? roots);
    return rows[(rows.indexOf(row) + rows.length + delta) % rows.length];
  }

  function mnemonic(rows: Row[], letter: string): boolean {
    const matches = enabled(rows).filter(row => row.item.mnemonic?.key.toLowerCase() === letter.toLowerCase());
    if (matches.length === 0) return false;
    if (matches.length === 1) choose(matches[0]);
    else select(matches[(matches.indexOf(current!) + 1) % matches.length]);
    return true;
  }

  function toggle(): void {
    if (current) dismiss();
    else select(enabled(roots)[0] ?? null);
  }

  function keydown(event: KeyboardEvent): boolean {
    if (!roots.length || event.defaultPrevented || event.isComposing) return false;
    const { key } = event;
    if (key === "Alt" && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
      if (!event.repeat) bareAlt = true;
      return true;
    }
    bareAlt = false;
    if (event.ctrlKey || event.metaKey) return false;
    if (event.altKey) return !event.repeat && mnemonic(roots, key);
    if (key === "F10" && !event.shiftKey) {
      if (!event.repeat) toggle();
      return true;
    }
    if (!current) return false;
    const row = current;
    const group = open.at(-1) === row ? row.children : row.parent?.children ?? roots;
    switch (key) {
      case "Escape":
        if (open.length > 1) select(open.at(-1)!);
        else dismiss();
        break;
      case "Tab": dismiss(); break;
      case "Home": select(enabled(group)[0] ?? row); break;
      case "End": select(enabled(group).at(-1) ?? row); break;
      case "ArrowDown": case "ArrowUp":
        if (!row.parent) enter(row, key === "ArrowUp");
        else select(sibling(row, key === "ArrowDown" ? 1 : -1));
        break;
      case "ArrowRight": case "ArrowLeft": {
        const delta = key === "ArrowRight" ? 1 : -1;
        if (!row.parent) select(sibling(row, delta));
        else if (delta === 1 && row.popup) enter(row);
        else if (delta === -1 && row.parent.parent) select(row.parent);
        else enter(sibling(open[0], delta));
        break;
      }
      case "Enter": case " ": if (!event.repeat) choose(row); break;
      default: return mnemonic(group, key);
    }
    return true;
  }

  function hit(target: unknown): Row | null {
    for (let node = target as Node | null; node; node = node.parentNode) {
      const row = byElement.get(node as Element);
      if (row && row.element.isConnected) return row;
    }
    return null;
  }

  document.addEventListener("keydown", e => { if (keydown(e as KeyboardEvent)) e.preventDefault(); });
  document.addEventListener("keyup", e => {
    if ((e as KeyboardEvent).key === "Alt" && bareAlt) {
      bareAlt = false;
      toggle();
      e.preventDefault();
    }
  });
  document.addEventListener("pointerdown", e => {
    const event = e as PointerEvent;
    if (!event.isPrimary) return;
    const row = hit(event.target);
    if (!row) { if (current) { dismiss(); e.preventDefault(); } return; }
    e.preventDefault();
    if (event.button !== 0 || !row.item.enabled) return;
    if (row.popup && !row.parent && open.includes(row)) { dismiss(); return; }
    pressed = event.pointerId;
    select(row, !!row.popup);
  });
  document.addEventListener("pointerover", e => {
    const row = hit(e.target);
    if (current && row?.item.enabled) select(row, !!row.popup);
  });
  document.addEventListener("pointerup", e => {
    const event = e as PointerEvent;
    if (pressed !== event.pointerId || event.button !== 0) return;
    pressed = null;
    const row = hit(e.target);
    if (row?.item.enabled && !row.popup) choose(row);
    e.preventDefault();
  });
  document.addEventListener("pointercancel", () => { pressed = null; });
  document.addEventListener("scroll", event => {
    const parent = open.findIndex(owner => owner.popup === event.target);
    if (parent >= 0) open.slice(parent + 1).forEach(position);
  }, true);
  document.defaultView?.addEventListener("resize", () => open.forEach(position));
  function accessibility(target: Element, action: string): boolean {
    const row = byElement.get(target);
    if (!row) return false;
    if (!row.item.enabled || !target.isConnected) return true;
    for (let owner = row.parent; owner; owner = owner.parent) if (!open.includes(owner)) return true;
    switch (action) {
      case "focus": select(row, open.includes(row)); break;
      case "blur": if (row === current) dismiss(); break;
      case "click": choose(row); break;
      case "expand": if (row.popup && !open.includes(row)) enter(row); break;
      case "collapse": if (open.includes(row)) select(row); break;
      default: return false;
    }
    return true;
  }
  return { update, dismiss, accessibility };
}
