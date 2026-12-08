// SPDX-License-Identifier: MIT

export interface Activation {
  id: string;
  source: "initial" | "secondLaunch" | "desktop";
  cwd: string | null;
  argv: string[];
  targets: ({kind: "file", path: string} | {kind: "url", url: string})[];
}

type Handler = (launch: Activation) => void;

export function installActivation(initial: () => string, watch: (active: boolean) => void, report: (error: unknown) => void) {
  const opens = new Set<Handler>();
  const launches = new Set<Handler>();
  function subscribe(set: Set<Handler>, listener: Handler): () => void {
    if (typeof listener !== "function") throw new TypeError("launch listener must be a function");
    const first = !opens.size && !launches.size;
    const entry: Handler = launch => listener(launch);
    set.add(entry);
    if (first) watch(true);
    return () => {
      if (set.delete(entry) && !opens.size && !launches.size) watch(false);
    };
  }
  return {
    api: {
      activation: Object.freeze({
        getInitial: async (): Promise<Activation> => JSON.parse(initial()),
        onOpen: (callback: Handler) => subscribe(opens, callback),
      }),
      singleInstance: Object.freeze({
        onSecondLaunch: (callback: Handler) => subscribe(launches, callback),
      }),
    },
    deliver(json: string) {
      const launch: Activation = JSON.parse(json);
      const handlers = [
        ...(launch.targets.length ? opens : []),
        ...(launch.source === "secondLaunch" ? launches : []),
      ];
      for (const callback of handlers) {
        try { callback(launch); } catch (error) { report(error); }
      }
    },
  };
}
