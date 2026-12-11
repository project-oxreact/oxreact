// SPDX-License-Identifier: MIT
//
// Tells the forced-layout detector when React is rendering. React hands every
// renderer's `internals` to the DevTools global hook when it loads, and the
// internals carry the dispatcher reference. During a function component's
// render that reference holds a real hooks dispatcher; at every other time it
// is null or React's "context only" dispatcher, whose hooks all throw (the
// same function, so `useState === useEffect`). That works in development and
// production builds of React 18 and 19. A class component's render() and the
// phase between components are not covered.
//
// Contract with the React DevTools prelude: when no hook exists the detector
// installs a minimal one carrying `__oxreactHook`. A prelude that finds it
// takes `injectListeners`, deletes the hook, installs the real one and calls
// every listener after its own `inject`, so this signal survives either order.

export type InjectListener = (id: number, internals: unknown) => void;
export type OxreactHookMarker = { injectListeners: InjectListener[] };
export type RenderProbe = { inRender(): boolean; component(): string | undefined };

type Internals = {
  currentDispatcherRef?: { H?: unknown; current?: unknown };
  getCurrentFiber?: () => { type?: { displayName?: string; name?: string } } | null;
};
type Hook = {
  inject?: (internals: unknown) => number;
  renderers?: Map<number, unknown>;
  __oxreactHook?: OxreactHookMarker;
  [key: string]: unknown;
};

const HOOK = "__REACT_DEVTOOLS_GLOBAL_HOOK__";

function hooksDispatcher(internals: Internals): boolean {
  const ref = internals.currentDispatcherRef;
  if (ref === undefined || ref === null || typeof ref !== "object") return false;
  const dispatcher = ("H" in ref ? ref.H : ref.current) as Record<string, unknown> | null | undefined;
  return dispatcher != null && dispatcher.useState !== dispatcher.useEffect;
}

export function createRenderProbe(): RenderProbe & { add(internals: unknown): void } {
  const renderers: Internals[] = [];
  return {
    add(internals) {
      if (typeof internals === "object" && internals !== null) renderers.push(internals as Internals);
    },
    inRender() {
      for (const internals of renderers) if (hooksDispatcher(internals)) return true;
      return false;
    },
    component() {
      for (const internals of renderers) {
        if (!hooksDispatcher(internals)) continue;
        // Only development builds know the current fiber.
        const type = internals.getCurrentFiber?.()?.type;
        const name = type?.displayName ?? type?.name;
        if (typeof name === "string" && name !== "") return name;
      }
      return undefined;
    },
  };
}

// Feeds every renderer React injects to `probe`. Installs a minimal hook only
// when none exists; otherwise wraps the hook's `inject`.
export function installRenderSignal(global: Record<PropertyKey, unknown>, probe: { add(internals: unknown): void }): void {
  const listener: InjectListener = (_id, internals) => probe.add(internals);
  const existing = global[HOOK] as Hook | undefined;
  if (existing === undefined) {
    const renderers = new Map<number, unknown>();
    const marker: OxreactHookMarker = { injectListeners: [listener] };
    const none = () => {};
    global[HOOK] = {
      __oxreactHook: marker,
      supportsFiber: true,
      isDisabled: false,
      renderers,
      inject(internals: unknown): number {
        const id = renderers.size + 1;
        renderers.set(id, internals);
        for (const each of marker.injectListeners) {
          try { each(id, internals); } catch { /* a listener must not break React */ }
        }
        return id;
      },
      onCommitFiberRoot: none,
      onCommitFiberUnmount: none,
      onPostCommitFiberRoot: none,
      onScheduleFiberRoot: none,
      checkDCE: none,
    } satisfies Hook;
    return;
  }
  const inject = existing.inject;
  if (typeof inject !== "function") return;
  existing.inject = function (this: unknown, internals: unknown): number {
    const id = inject.call(this, internals);
    try { listener(id, internals); } catch { /* as above */ }
    return id;
  };
  existing.renderers?.forEach((internals, id) => listener(id, internals));
}
