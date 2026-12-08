// SPDX-License-Identifier: MIT
import { channelSink } from "./channel.js";

type Permission = "granted" | "denied" | "default";
type Options = Record<string, unknown>;
export interface DesktopNotification {
  new(title: string, options?: Options): {addEventListener(type: string, cb: () => void, options: {once: boolean}): void};
  permission: Permission;
  requestPermission(): Promise<Permission>;
}

// The official sendNotification constructs window.Notification directly. The
// document calls this hook only when the optional Tauri prelude is installed.
export function validateNotificationOptions(options: Options): void {
  for (const key of ["schedule", "actionTypeId", "channelId", "id", "largeBody", "summary",
    "group", "groupSummary", "sound", "inboxLines", "largeIcon", "iconColor", "attachments",
    "extra", "ongoing", "autoCancel", "visibility", "number", "when", "usesChronometer",
    "chronometerCountDown"]) {
    if (options[key] !== undefined) throw new TypeError(`Tauri notification option ${key} is unsupported`);
  }
}

export async function notificationCommand(service: DesktopNotification | undefined, command: string, args: Options,
  deliver: (id: number, data: unknown) => void) {
  if (command === "register_listener" || command === "registerListener") channelSink(args.handler, deliver).end();
  if (!["is_permission_granted", "request_permission", "notify"].includes(command)) {
    throw new Error(`Unsupported Tauri notification command: ${command}`);
  }
  if (!service) throw new Error("The desktop notification service is unavailable");
  if (command === "is_permission_granted") return service.permission === "granted";
  if (command === "request_permission") return service.requestPermission();
  const options = args.options as Options | undefined;
  if (typeof options?.title !== "string") throw new TypeError("Expected a notification title");
  validateNotificationOptions(options);
  const note = new service(options.title, options);
  return new Promise<void>((resolve, reject) => {
    note.addEventListener("show", resolve, {once: true});
    note.addEventListener("error", () => reject(new Error("Desktop notification delivery failed")), {once: true});
  });
}
