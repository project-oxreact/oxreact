// SPDX-License-Identifier: MIT
interface Open {
  source: "initial" | "secondLaunch" | "desktop";
  targets: ({kind: "url"; url: string} | {kind: "file"; path: string})[];
}
export interface NativeActivation {
  getInitial(): Promise<Open>;
  onOpen(callback: (event: Open) => void): () => void;
}

function urls(event: Open): string[] {
  return event.targets.flatMap(target => target.kind === "url" ? [target.url] : []);
}

export async function deepLinkCommand(activation: NativeActivation | undefined, command: string) {
  if (command !== "get_current" || !activation) throw `plugin:deep-link|${command} is not available in Strange Quark`;
  const current = urls(await activation.getInitial());
  return current.length ? current : null;
}

export function listenForUrls(activation: NativeActivation | undefined, deliver: (urls: string[]) => void) {
  if (!activation) throw new Error("deep-link://new-url requires shell.urlSchemes");
  return activation.onOpen(event => {
    if (event.source === "initial") return; // getCurrent owns the startup open.
    const opened = urls(event);
    if (opened.length) deliver(opened);
  });
}
