// SPDX-License-Identifier: MIT
import { useEffect, useLayoutEffect, useRef, useState } from "react";

declare global {
  interface Window {
    __interactionLog?: string[];
    __clearInteractionLog?: () => void;
  }
}

export function App({ onUnmountRoot }: { onUnmountRoot: () => void }) {
  const [pressed, setPressed] = useState(false);
  const [disclosureOpen, setDisclosureOpen] = useState(false);
  const [agreed, setAgreed] = useState(false);
  const [name, setName] = useState("");
  const [nameTouched, setNameTouched] = useState(false);
  const [imeText, setImeText] = useState("");
  const [composing, setComposing] = useState(false);
  const [presentCount, setPresentCount] = useState(0);
  const [revision, setRevision] = useState(0);

  const disclosureBtnRef = useRef<HTMLButtonElement | null>(null);
  const logRef = useRef<string[]>([]);

  const pushLog = (entry: string) => {
    logRef.current.push(entry);
    window.__interactionLog = logRef.current;
  };

  useEffect(() => {
    window.__interactionLog = logRef.current;
    window.__clearInteractionLog = () => {
      logRef.current.length = 0;
    };
    document.body.setAttribute("data-interaction-mounted", "true");
    document.body.removeAttribute("data-interaction-unmounted");

    const onSelectionChange = () => {
      const sel = window.getSelection();
      const text = sel ? sel.toString() : "";
      pushLog(`selectionchange:${text}`);
    };
    document.addEventListener("selectionchange", onSelectionChange);
    return () => {
      document.removeEventListener("selectionchange", onSelectionChange);
      document.body.setAttribute("data-interaction-mounted", "false");
      document.body.setAttribute("data-interaction-unmounted", "true");
    };
  }, []);

  useLayoutEffect(() => {
    if (revision > 0) {
      pushLog(`layout-effect:${revision}`);
    }
  }, [revision]);

  useEffect(() => {
    if (revision > 0) {
      pushLog(`effect:${revision}`);
    }
  }, [revision]);

  const nameInvalid = nameTouched && name.trim().length < 2;

  function handleTogglePress() {
    pushLog("click:toggle-press");
    setPressed((prev) => !prev);
    setRevision((r) => r + 1);
  }

  function handleToggleDisclosure() {
    pushLog("click:toggle-disclosure");
    setDisclosureOpen((prev) => !prev);
    setRevision((r) => r + 1);
  }

  function handleCloseDisclosure() {
    pushLog("close:disclosure");
    setDisclosureOpen(false);
    setRevision((r) => r + 1);
    disclosureBtnRef.current?.focus();
  }

  function handleFlipBanner() {
    pushLog("click:flip-banner");
    setPresentCount((c) => c + 1);
    setRevision((r) => r + 1);
  }

  return (
    <main className="shell">
      <section className="card" aria-labelledby="page-heading">
        <header className="top-row">
          <h1 id="page-heading" className="title">
            Interaction and Accessibility Lab
          </h1>
          <div
            className={presentCount > 0 ? "present-banner active" : "present-banner idle"}
            role="status"
            aria-label={presentCount > 0 ? `Presented #${presentCount}` : "Standby"}
            data-testid="present-banner"
          >
            {presentCount > 0 ? `Presented #${presentCount}` : "Standby"}
          </div>
        </header>

        <div className="row controls" role="group" aria-label="Primary actions">
          <button
            id="toggle-press"
            type="button"
            className={pressed ? "btn primary active" : "btn primary"}
            data-testid="toggle-press"
            aria-pressed={pressed}
            onPointerDown={() => pushLog("pointerdown:toggle-press")}
            onMouseDown={() => pushLog("mousedown:toggle-press")}
            onFocus={() => pushLog("focus:toggle-press")}
            onPointerUp={() => pushLog("pointerup:toggle-press")}
            onMouseUp={() => pushLog("mouseup:toggle-press")}
            onClick={handleTogglePress}
          >
            Pin mode
          </button>

          <button
            id="toggle-disclosure"
            ref={disclosureBtnRef}
            type="button"
            className="btn secondary"
            data-testid="toggle-disclosure"
            aria-expanded={disclosureOpen}
            aria-controls="disclosure-region"
            aria-details={disclosureOpen ? "disclosure-region" : undefined}
            onFocus={() => pushLog("focus:toggle-disclosure")}
            onClick={handleToggleDisclosure}
          >
            Show details
          </button>

          <button
            id="flip-banner"
            type="button"
            className="btn accent"
            data-testid="flip-banner"
            onFocus={() => pushLog("focus:flip-banner")}
            onClick={handleFlipBanner}
          >
            Present update
          </button>

          <button
            id="action-submit"
            type="button"
            className="btn ghost"
            data-testid="action-submit"
            disabled={!agreed}
            onClick={() => pushLog("click:submit")}
          >
            Apply changes
          </button>
        </div>

        {disclosureOpen ? (
          <section
            id="disclosure-region"
            className="disclosure"
            aria-label="Disclosure details"
            data-testid="disclosure-region"
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                pushLog("keydown:Escape");
                handleCloseDisclosure();
              }
            }}
          >
            <span className="disclosure-text" data-testid="disclosure-text">
              Expanded panel ready
            </span>
            <button
              id="disclosure-close"
              type="button"
              className="btn compact"
              data-testid="disclosure-close"
              onClick={handleCloseDisclosure}
            >
              Close details
            </button>
          </section>
        ) : null}

        <div className="row field-row">
          <label className="checkbox-label" htmlFor="agree-checkbox">
            <input
              id="agree-checkbox"
              type="checkbox"
              data-testid="agree-checkbox"
              checked={agreed}
              onFocus={() => pushLog("focus:agree-checkbox")}
              onChange={(e) => {
                pushLog(`change:agree:${e.target.checked}`);
                setAgreed(e.target.checked);
                setRevision((r) => r + 1);
              }}
            />
            <span>Accept updates</span>
          </label>

          <div className="field-group">
            <label className="field-label" htmlFor="name-input">
              Display name
            </label>
            <input
              id="name-input"
              type="text"
              className={nameInvalid ? "text-input invalid" : "text-input"}
              data-testid="name-input"
              aria-describedby="name-hint"
              aria-invalid={nameInvalid}
              value={name}
              onFocus={() => pushLog("focus:name-input")}
              onBlur={() => {
                pushLog("blur:name-input");
                setNameTouched(true);
              }}
              onChange={(e) => {
                pushLog(`input:name:${e.target.value}`);
                setName(e.target.value);
                setNameTouched(true);
              }}
            />
            <div id="name-hint" className="hint" data-testid="name-hint">
              Enter at least 2 characters
            </div>
          </div>
        </div>

        <div className="row editors-row">
          <div className="field-group">
            <label className="field-label" htmlFor="ime-input">
              Composition field
            </label>
            <input
              id="ime-input"
              type="text"
              className="text-input"
              data-testid="ime-input"
              value={imeText}
              onFocus={() => pushLog("focus:ime-input")}
              onCompositionStart={(e) => {
                setComposing(true);
                pushLog(`compositionstart:${e.data ?? ""}`);
              }}
              onCompositionUpdate={(e) => {
                pushLog(`compositionupdate:${e.data ?? ""}`);
              }}
              onCompositionEnd={(e) => {
                setComposing(false);
                pushLog(`compositionend:${e.data ?? ""}`);
              }}
              onChange={(e) => {
                setImeText(e.target.value);
                pushLog(`input:ime:${e.target.value}`);
              }}
            />
            <div className="hint" data-testid="ime-status">
              {composing ? "composing" : `committed:${imeText}`}
            </div>
          </div>

          <div className="field-group">
            <div id="rich-label" className="field-label">
              Editable text
            </div>
            <div
              id="rich-editor"
              className="rich-editor"
              contentEditable
              suppressContentEditableWarning
              role="textbox"
              aria-labelledby="rich-label"
              data-testid="rich-editor"
              onFocus={() => pushLog("focus:rich-editor")}
              onBlur={() => pushLog("blur:rich-editor")}
            >
              alpha beta gamma
            </div>
          </div>
        </div>

        <footer className="footer-row">
          <div className="meta" data-testid="revision-badge">
            Revision {revision}
          </div>
          <button
            id="unmount-root"
            type="button"
            className="btn danger"
            data-testid="unmount-root"
            onClick={onUnmountRoot}
          >
            Unmount lab
          </button>
        </footer>
      </section>
    </main>
  );
}
