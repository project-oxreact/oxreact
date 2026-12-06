// SPDX-License-Identifier: MIT
import { channelSink } from "./channel.js";
import type { Resources } from "./resources.js";

type Point = {x: number; y: number};
type Geometry = {position: Point | null; rect: {position: Point; size: {width: number; height: number}} | null};
type Options = {icon?: string; tooltip?: string};
interface Item {
  onClick(handler: (kind: string, geometry: Geometry) => void): () => void;
  update(options: Options): Promise<void>;
  remove(): Promise<void>;
}
export interface NativeTray {
  create(options: Options & {id: string}): Promise<Item>;
}

function packedIcon(icon: unknown): string {
  if (typeof icon !== "string" || !icon.startsWith("/")) {
    throw new Error("Tray icons require an absolute packed PNG path");
  }
  return icon;
}

export function trayPlugin(host: {readonly tray?: NativeTray}, resources: Resources,
  callback: (id: number, data: unknown) => void, randomId: () => number) {
  const items = new Map<number, Item>();

  return async (command: string, args: Record<string, unknown>) => {
    if (command === "new") {
      const channel = channelSink(args.handler, callback);
      try {
        const options = args.options as Record<string, unknown>;
        for (const key of Object.keys(options)) {
          if (!["id", "icon", "tooltip"].includes(key) && options[key] != null) {
            throw new Error(`Unsupported tray option: ${key}`);
          }
        }
        const id = options.id ?? `tauri-${randomId()}`;
        if (typeof id !== "string" || !id) throw new Error("Expected a nonempty tray id");
        if (!host.tray) throw new Error("System tray is not available");
        const item = await host.tray.create({
          id, ...(options.icon != null && {icon: packedIcon(options.icon)}),
          ...(options.tooltip != null && {tooltip: String(options.tooltip)}),
        });
        const off = item.onClick((kind, geometry) => {
          const button = {primary: "Left", secondary: "Middle", context: "Right"}[kind];
          if (!button) return;
          const position = geometry.position ?? {x: 0, y: 0};
          const rect = geometry.rect ?? {position: {x: 0, y: 0}, size: {width: 0, height: 0}};
          channel.send({type: "Click", id, button, buttonState: "Down", position, rect});
        });
        const rid = resources.add(async () => {
          await item.remove();
          items.delete(rid);
          off();
          channel.end();
        });
        items.set(rid, item);
        return [rid, id];
      } catch (error) {
        channel.end();
        throw error;
      }
    }
    if (command !== "set_icon" && command !== "set_tooltip") {
      throw new Error(`plugin:tray|${command} is not available in Strange Quark`);
    }
    const item = items.get(Number(args.rid));
    if (!item) throw new Error(`Invalid tray resource id ${args.rid}`);
    return item.update(command === "set_icon" ? {icon: packedIcon(args.icon)} : {tooltip: String(args.tooltip ?? "")});
  };
}
