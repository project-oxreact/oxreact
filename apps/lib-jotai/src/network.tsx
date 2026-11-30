// SPDX-License-Identifier: MIT
// The app's network layer. Reads go to the app's own static JSON files with
// fetch, at a relative URL, so the same request works from a static server and
// from a pack. Every request is counted, and while "Hold responses" is on,
// requests wait until it is switched off, so a script can check loading
// states without racing the network.

import { useSyncExternalStore } from "react";

export type NetworkState = {
  holding: boolean;
  held: number;
  requests: Readonly<Record<string, number>>;
};

// Responses start held, so the first screen shows the first requests loading.
let state: NetworkState = { holding: true, held: 0, requests: {} };
const waiting: Array<() => void> = [];
const listeners = new Set<() => void>();

function update(next: Partial<NetworkState>) {
  state = { ...state, ...next };
  for (const listener of listeners) listener();
}

/** Switching holding off releases every held request. */
export function setHolding(holding: boolean) {
  update(holding ? { holding } : { holding, held: 0 });
  if (!holding) for (const release of waiting.splice(0)) release();
}

/** Counts a request and waits while responses are held. */
export async function request(label: string): Promise<void> {
  // Libraries may start a request during a render; never update the
  // network store synchronously from inside one.
  await null;
  update({ requests: { ...state.requests, [label]: (state.requests[label] ?? 0) + 1 } });
  if (state.holding) {
    update({ held: state.held + 1 });
    await new Promise<void>((resolve) => waiting.push(resolve));
  }
}

export async function getJson<T>(path: string): Promise<T> {
  await request(`GET ${path}`);
  const response = await fetch(`.${path}`);
  if (!response.ok) throw new Error(`GET ${path}: HTTP ${response.status}`);
  return (await response.json()) as T;
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useNetwork(): NetworkState {
  return useSyncExternalStore(subscribe, () => state);
}

export function NetworkPanel() {
  const network = useNetwork();
  const entries = Object.entries(network.requests).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return (
    <footer className="network" data-testid="network">
      <div className="network-bar">
        <button
          type="button"
          className={network.holding ? "toggle on" : "toggle"}
          data-testid="hold"
          aria-pressed={network.holding}
          onClick={() => setHolding(!network.holding)}
        >
          Hold responses
        </button>
        <span className="held" data-testid="held" data-held={network.held}>
          {network.held} held
        </span>
      </div>
      <ul className="requests" data-testid="requests">
        {entries.map(([label, count]) => (
          <li key={label} className="request" data-testid="request">
            {label} ×{count}
          </li>
        ))}
      </ul>
    </footer>
  );
}
