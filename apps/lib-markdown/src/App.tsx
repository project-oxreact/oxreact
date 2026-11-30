// SPDX-License-Identifier: MIT
import DOMPurify from "dompurify";
import { marked } from "marked";
import { useMemo, useState } from "react";

const FENCE = "```";

const SAMPLE = [
  "# Release notes",
  "",
  "Some `code`, **bold** and *italic* text.",
  "",
  "- Tables",
  "- Code blocks",
  "  1. nested",
  "  2. ordered",
  "",
  "| Item | State | Count |",
  "| :--- | :---: | ----: |",
  "| A    | done  | 3     |",
  "| B    | open  | 12    |",
  "",
  `${FENCE}js`,
  "const total = sum(items);",
  FENCE,
  "",
  "> Quoted [link](https://example.com)",
].join("\n");

// Classic XSS and mXSS vectors. Every handler would bump window.__xss.
const PAYLOAD = [
  "## Payloads",
  "",
  "<script>window.__xss = 1</script>",
  "",
  '<b onmouseover="window.__xss = 2">hover me</b> or <a href="javascript:window.__xss = 3">this link</a>',
  "",
  '<svg width="24" height="24" onload="window.__xss = 4"><circle cx="12" cy="12" r="8" fill="#16a34a"/></svg>',
  "",
  '<iframe srcdoc="<script>parent.__xss = 5</script>"></iframe>',
  "",
  '<p style="color: rgb(220, 38, 38)" onclick="window.__xss = 6">A styled paragraph keeps its style.</p>',
  "",
  // Strange Quark lays out no MathML, so the mXSS vector sits in a hidden
  // block: the checkpoint compares what DOMPurify leaves, not MathML layout.
  '<div hidden><math><mtext><table><mglyph><style><img src=x onerror="window.__xss = 7"></style></mglyph></table></mtext></math></div>',
  "",
  '<form action="javascript:window.__xss = 8"><button formaction="javascript:window.__xss = 9">Send</button></form>',
].join("\n");

type Removed = { element?: Node; attribute?: Attr | null; from?: Node };

function describe(entry: Removed): string {
  if (entry.element) return `<${entry.element.nodeName.toLowerCase()}>`;
  return `${entry.from?.nodeName.toLowerCase() ?? "?"}@${entry.attribute?.name ?? "?"}`;
}

function render(source: string) {
  const raw = marked.parse(source, { async: false });
  const clean = DOMPurify.sanitize(raw);
  const removed = (DOMPurify.removed as Removed[]).map(describe);
  return { clean, removed };
}

export function App() {
  const [source, setSource] = useState(SAMPLE);
  const { clean, removed } = useMemo(() => render(source), [source]);

  return (
    <main className="shell">
      <header className="header">
        <h1 className="title">Markdown</h1>
        <div className="actions">
          <button type="button" data-testid="load-sample" onClick={() => setSource(SAMPLE)}>
            Sample
          </button>
          <button type="button" data-testid="load-payload" onClick={() => setSource(PAYLOAD)}>
            XSS payload
          </button>
          <button type="button" data-testid="clear" onClick={() => setSource("")}>
            Clear
          </button>
        </div>
      </header>
      <div className="panes">
        <textarea
          className="editor"
          data-testid="editor"
          spellCheck={false}
          wrap="off"
          value={source}
          onChange={(event) => setSource(event.target.value)}
        />
        <article className="preview" data-testid="preview" dangerouslySetInnerHTML={{ __html: clean }} />
      </div>
      <footer className="footer" data-testid="removed">
        {removed.length === 0 ? "Sanitizer removed nothing" : `Sanitizer removed ${removed.length}: ${removed.join(" ")}`}
      </footer>
    </main>
  );
}
