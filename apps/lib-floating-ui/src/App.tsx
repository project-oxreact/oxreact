// SPDX-License-Identifier: MIT
// Floating UI used directly: @floating-ui/dom's computePosition and
// autoUpdate place a popover against a reference inside a scroll container
// (offset, flip, shift, arrow and hide against the container) and a side tip
// against a reference that grows (ResizeObserver); @floating-ui/react drives
// tooltips that open on hover and on keyboard focus.

import { arrow, autoUpdate, computePosition, flip, hide, offset, shift } from "@floating-ui/dom";
import type { Placement } from "@floating-ui/dom";
import {
  FloatingArrow,
  FloatingPortal,
  arrow as reactArrow,
  autoUpdate as reactAutoUpdate,
  flip as reactFlip,
  offset as reactOffset,
  shift as reactShift,
  useDismiss,
  useFloating,
  useFocus,
  useHover,
  useInteractions,
  useRole,
} from "@floating-ui/react";
import { useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";

type Placed = { placement: Placement; x: number; y: number; arrowX: number | null; arrowY: number | null; hidden: boolean };

const staticSide = { top: "bottom", right: "left", bottom: "top", left: "right" } as const;

/** Positions `floating` against `reference` with @floating-ui/dom until unmounted. */
function usePlacement(
  reference: React.RefObject<HTMLElement | null>,
  floating: React.RefObject<HTMLElement | null>,
  arrowElement: React.RefObject<HTMLElement | null>,
  options: { placement: Placement; boundary?: React.RefObject<HTMLElement | null> },
): Placed | null {
  const [placed, setPlaced] = useState<Placed | null>(null);
  useLayoutEffect(() => {
    const referenceEl = reference.current!;
    const floatingEl = floating.current!;
    const arrowEl = arrowElement.current!;
    const boundary = options.boundary?.current ?? "clippingAncestors";
    let active = true;
    const update = () => {
      void computePosition(referenceEl, floatingEl, {
        strategy: "fixed",
        placement: options.placement,
        middleware: [
          offset(10),
          flip({ boundary, padding: 4 }),
          shift({ boundary, padding: 4 }),
          arrow({ element: arrowEl, padding: 6 }),
          hide({ boundary }),
        ],
      }).then(({ x, y, placement, middlewareData }) => {
        if (!active) return;
        const hidden = middlewareData.hide?.referenceHidden ?? false;
        Object.assign(floatingEl.style, { left: `${x}px`, top: `${y}px`, visibility: hidden ? "hidden" : "visible" });
        const side = placement.split("-")[0] as keyof typeof staticSide;
        const { x: arrowX = null, y: arrowY = null } = middlewareData.arrow ?? {};
        Object.assign(arrowEl.style, {
          left: arrowX === null ? "" : `${arrowX}px`,
          top: arrowY === null ? "" : `${arrowY}px`,
          right: "",
          bottom: "",
          [staticSide[side]]: "-6px",
        });
        floatingEl.dataset.placement = placement;
        setPlaced({ placement, x, y, arrowX, arrowY, hidden });
      });
    };
    const cleanup = autoUpdate(referenceEl, floatingEl, update);
    return () => {
      active = false;
      cleanup();
    };
  }, [reference, floating, arrowElement, options.placement, options.boundary]);
  return placed;
}

function describe(placed: Placed | null): string {
  return placed ? `${placed.placement} at ${Math.round(placed.x)}, ${Math.round(placed.y)}` : "measuring";
}

function ScrollLab() {
  const scroller = useRef<HTMLDivElement>(null);
  const anchor = useRef<HTMLButtonElement>(null);
  const popover = useRef<HTMLDivElement>(null);
  const tip = useRef<HTMLDivElement>(null);
  const placed = usePlacement(anchor, popover, tip, { placement: "bottom", boundary: scroller });
  return (
    <section className="lab scroll-lab">
      <h2>Scroll container</h2>
      <div className="scroller" ref={scroller} data-testid="scroller">
        <div className="track">
          <button type="button" className="anchor" ref={anchor} data-testid="anchor">
            Anchor
          </button>
        </div>
      </div>
      <div className="popover" ref={popover} data-testid="popover" role="dialog" aria-label="Anchored popover">
        <strong>Popover</strong>
        <span data-testid="popover-info">{describe(placed)}</span>
        <div className="arrow" ref={tip} data-testid="popover-arrow" />
      </div>
    </section>
  );
}

function ResizeLab() {
  const [wide, setWide] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const side = useRef<HTMLDivElement>(null);
  const tip = useRef<HTMLDivElement>(null);
  const placed = usePlacement(box, side, tip, { placement: "right" });
  return (
    <section className="lab resize-lab">
      <h2>Growing reference</h2>
      <div className={wide ? "box wide" : "box"} ref={box} data-testid="box">
        Box
      </div>
      <button type="button" className="grow" data-testid="grow" onClick={() => setWide((value) => !value)}>
        {wide ? "Shrink" : "Grow"}
      </button>
      <div className="side" ref={side} data-testid="side">
        <span data-testid="side-info">{describe(placed)}</span>
        <div className="arrow" ref={tip} data-testid="side-arrow" />
      </div>
    </section>
  );
}

function Tooltip({ label, placement, testid, children }: { label: string; placement: Placement; testid: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  const arrowRef = useRef<SVGSVGElement>(null);
  const { refs, floatingStyles, context, placement: finalPlacement } = useFloating({
    open,
    onOpenChange: setOpen,
    placement,
    whileElementsMounted: reactAutoUpdate,
    middleware: [reactOffset(10), reactFlip({ padding: 8 }), reactShift({ padding: 8 }), reactArrow({ element: arrowRef })],
  });
  const hover = useHover(context, { move: false });
  const focus = useFocus(context);
  const dismiss = useDismiss(context);
  const role = useRole(context, { role: "tooltip" });
  const { getReferenceProps, getFloatingProps } = useInteractions([hover, focus, dismiss, role]);
  return (
    <>
      <button type="button" className="tool" ref={refs.setReference} data-testid={testid} {...getReferenceProps()}>
        {children}
      </button>
      {open ? (
        <FloatingPortal>
          <div
            className="tooltip"
            ref={refs.setFloating}
            style={floatingStyles}
            data-testid={`${testid}-tip`}
            data-placement={finalPlacement}
            {...getFloatingProps()}
          >
            {label}
            <FloatingArrow ref={arrowRef} context={context} width={12} height={6} fill="#0f172a" />
          </div>
        </FloatingPortal>
      ) : null}
    </>
  );
}

export function App() {
  return (
    <main className="shell">
      <h1>Floating UI</h1>
      <ScrollLab />
      <ResizeLab />
      <section className="lab tools">
        <h2>Tooltips</h2>
        <Tooltip label="Saves the draft" placement="top" testid="save">
          Save
        </Tooltip>
        <Tooltip label="Flips to the left" placement="right" testid="edge">
          Edge
        </Tooltip>
      </section>
    </main>
  );
}
