// SPDX-License-Identifier: MIT
import { useCallback, useEffect, useRef, useState } from "react";

interface GeometryReading {
  beforeHeight: number;
  afterHeight: number;
  width: number;
  deltaHeight: number;
}

function ThresholdBanner({
  count,
  onLifecycle,
}: {
  count: number;
  onLifecycle: (entry: string) => void;
}) {
  useEffect(() => {
    onLifecycle("threshold:mount");
    return () => {
      onLifecycle("threshold:unmount");
    };
  }, [onLifecycle]);

  return (
    <div
      className="banner active"
      role="status"
      aria-label={`Threshold reached: ${count}`}
      data-testid="threshold-banner"
    >
      Threshold reached: {count}
    </div>
  );
}

function BelowThresholdNotice() {
  return (
    <div className="banner idle" data-testid="below-threshold">
      Below threshold (need 2)
    </div>
  );
}

function DetailsPanel({
  count,
  confirmed,
  onConfirm,
  onLifecycle,
}: {
  count: number;
  confirmed: boolean;
  onConfirm: () => void;
  onLifecycle: (entry: string) => void;
}) {
  useEffect(() => {
    onLifecycle("details:mount");
    return () => {
      onLifecycle("details:unmount");
    };
  }, [onLifecycle]);

  return (
    <section
      className="details-panel"
      aria-label="Counter details"
      data-testid="details-panel"
    >
      <div className="details-copy" data-testid="details-copy">
        Details active for count {count}
      </div>
      <div className="details-actions">
        <button
          type="button"
          className="btn accent"
          data-testid="details-confirm"
          aria-pressed={confirmed}
          onClick={onConfirm}
        >
          Confirm details
        </button>
        {confirmed ? (
          <span className="pill" data-testid="details-confirmed">
            Confirmed
          </span>
        ) : null}
      </div>
    </section>
  );
}

export function App({ onUnmountRoot }: { onUnmountRoot: () => void }) {
  const [count, setCount] = useState(0);
  const [showDetails, setShowDetails] = useState(false);
  const [detailsConfirmed, setDetailsConfirmed] = useState(false);
  const [expandedBox, setExpandedBox] = useState(false);
  const [measured, setMeasured] = useState<GeometryReading | null>(null);
  const [lifecycle, setLifecycle] = useState<string[]>([]);
  const boxRef = useRef<HTMLDivElement | null>(null);

  const recordLifecycle = useCallback((entry: string) => {
    setLifecycle((entries) => [...entries, entry]);
  }, []);

  useEffect(() => {
    document.body.setAttribute("data-app-mounted", "true");
    document.body.removeAttribute("data-app-unmounted");
    return () => {
      document.body.setAttribute("data-app-mounted", "false");
      document.body.setAttribute("data-app-unmounted", "true");
    };
  }, []);

  function handleIncrement() {
    setCount((prev) => prev + 1);
  }

  function handleBatchDouble() {
    setCount((prev) => prev + 1);
    setCount((prev) => prev + 1);
  }

  function handleGrowAndMeasure() {
    const el = boxRef.current;
    if (!el) return;
    const beforeHeight = Math.round(el.getBoundingClientRect().height);
    const nextExpanded = !expandedBox;
    const targetHeight = nextExpanded ? 120 : 40;
    // Perform a synchronous DOM style write followed immediately by a
    // synchronous geometry read (M2 contract: flush pending writes before read).
    el.style.height = `${targetHeight}px`;
    const rect = el.getBoundingClientRect();
    const afterHeight = Math.round(rect.height);
    const width = Math.round(rect.width);
    setExpandedBox(nextExpanded);
    setMeasured({
      beforeHeight,
      afterHeight,
      width,
      deltaHeight: afterHeight - beforeHeight,
    });
  }

  function handleToggleDetails() {
    setShowDetails((open) => {
      if (open) setDetailsConfirmed(false);
      return !open;
    });
  }

  function handleReset() {
    setCount(0);
    setShowDetails(false);
    setDetailsConfirmed(false);
    setExpandedBox(false);
    if (boxRef.current) {
      boxRef.current.style.height = "40px";
    }
    setMeasured(null);
  }

  return (
    <main className="shell">
      <section className="card">
        <h1 className="title">Conditional Counter</h1>
        <div className="readout" data-testid="count">
          {count}
        </div>

        <div className="controls">
          <button
            type="button"
            className="btn primary"
            data-testid="inc"
            onClick={handleIncrement}
          >
            Increment (+1)
          </button>
          <button
            type="button"
            className="btn secondary"
            data-testid="batch-inc"
            onClick={handleBatchDouble}
          >
            Batch +2
          </button>
          <button
            type="button"
            className="btn ghost"
            data-testid="reset"
            onClick={handleReset}
          >
            Reset counter
          </button>
        </div>

        <div className="branch-slot" data-testid="branch-slot">
          {count >= 2 ? (
            <ThresholdBanner count={count} onLifecycle={recordLifecycle} />
          ) : (
            <BelowThresholdNotice />
          )}
        </div>

        <div className="secondary-controls">
          <button
            type="button"
            className="btn outline"
            data-testid="toggle-details"
            aria-expanded={showDetails}
            onClick={handleToggleDetails}
          >
            Toggle details
          </button>
          <button
            type="button"
            className="btn outline"
            data-testid="grow-and-measure"
            aria-pressed={expandedBox}
            onClick={handleGrowAndMeasure}
          >
            Grow and measure
          </button>
          <button
            type="button"
            className="btn danger"
            data-testid="unmount-root"
            onClick={onUnmountRoot}
          >
            Unmount app
          </button>
        </div>

        {showDetails ? (
          <DetailsPanel
            count={count}
            confirmed={detailsConfirmed}
            onConfirm={() => setDetailsConfirmed(true)}
            onLifecycle={recordLifecycle}
          />
        ) : null}

        <div className="measure-wrap">
          <div
            ref={boxRef}
            className={expandedBox ? "measured-box expanded" : "measured-box"}
            style={{ height: expandedBox ? "120px" : "40px" }}
            data-testid="measured-box"
          >
            Box {expandedBox ? "120px" : "40px"}
          </div>
          <div className="geometry-readout" data-testid="geometry-readout">
            {measured
              ? `${measured.beforeHeight} -> ${measured.afterHeight} (${measured.deltaHeight >= 0 ? "+" : ""}${measured.deltaHeight}px, w=${measured.width})`
              : "unmeasured"}
          </div>
        </div>

        <div className="lifecycle-wrap">
          <div className="lifecycle-title" data-testid="lifecycle-count">
            Lifecycle ({lifecycle.length})
          </div>
          <ul className="lifecycle-list" data-testid="lifecycle-log">
            {lifecycle.map((entry, idx) => (
              <li key={idx} className="lifecycle-item" data-testid="lifecycle-item">
                {entry}
              </li>
            ))}
          </ul>
        </div>
      </section>
    </main>
  );
}
