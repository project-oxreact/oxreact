// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { createRoot } from "react-dom/client";

function preview(revision: number) {
  return `<!doctype html><title>Proof ${revision}</title>
    <style>html { background: #e7eef0 } body { margin: 16px; height: 420px; font: 16px sans-serif }
      input, button { display: block; margin-top: 8px }</style>
    <label>Annotation <input id="annotation"></label>
    <button id="send">Send annotation</button>
    <script>
      document.querySelector("#send").onclick = () => parent.postMessage(document.querySelector("input").value, "*");
      parent.postMessage("Proof ${revision}", "*");
    </script>`;
}

function FramePreview() {
  const [mode, setMode] = useState<"draft" | "proof" | "file" | "closed">("draft");
  const [revision, setRevision] = useState(0);
  const [frame, setFrame] = useState<HTMLIFrameElement | null>(null);
  const [status, setStatus] = useState("Draft");
  useEffect(() => {
    if (!frame) return;
    const previewWindow = frame.contentWindow;
    function receive(event: MessageEvent) {
      if (event.source === previewWindow && typeof event.data === "string") setStatus(event.data);
    }
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, [frame]);

  function update() {
    setRevision(revision + 1);
    setMode("proof");
  }
  return <main>
    <h1>Frame preview</h1>
    <button id="update" onClick={update}>Update proof</button>
    <button id="file" onClick={() => setMode("file")}>Open packaged file</button>
    <button id="close" onClick={() => { setMode("closed"); setStatus("Closed"); }}>Close preview</button>
    {mode !== "closed" && <iframe title="Document preview" ref={setFrame}
      srcDoc={mode === "proof" ? preview(revision) : undefined}
      src={mode === "file" ? "packaged.html" : undefined} />}
    {mode === "draft" && frame?.contentDocument?.body && createPortal(
      <button id="draft" onClick={() => setStatus("Draft selected")}>Select draft</button>,
      frame.contentDocument.body
    )}
    <p id="status" aria-live="polite">{status}</p>
  </main>;
}

createRoot(document.getElementById("root")!).render(<FramePreview />);
