// SPDX-License-Identifier: MIT
import katex from "katex";
import { useLayoutEffect, useMemo, useRef, useState } from "react";

type Formula = { id: string; label: string; tex: string };

// Display formulas: fractions, roots, limits, matrices and alignment, each a
// stack of inline tables positioned with fractional vertical-align.
const GALLERY: Formula[] = [
  { id: "quadratic", label: "Fraction and root", tex: String.raw`x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}` },
  { id: "sum", label: "Sum with limits", tex: String.raw`\sum_{k=1}^{n} k^2 = \frac{n(n+1)(2n+1)}{6}` },
  { id: "integral", label: "Integral", tex: String.raw`\int_{0}^{\infty} e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}` },
  { id: "matrix", label: "Matrix", tex: String.raw`\det\begin{pmatrix} a & b \\ c & d \end{pmatrix} = ad - bc` },
  { id: "aligned", label: "Aligned", tex: String.raw`\begin{aligned} (x+1)^2 &= x^2 + 2x + 1 \\ \sqrt[3]{27} &= 3 \end{aligned}` },
  { id: "cases", label: "Cases", tex: String.raw`|x| = \begin{cases} x & \text{if } x \ge 0 \\ -x & \text{otherwise} \end{cases}` },
  { id: "delimiters", label: "Delimiters", tex: String.raw`\Bigg( \bigg[ \Big\{ \big\langle x \big\rangle \Big\} \bigg] \Bigg)` },
  {
    id: "sizes",
    label: "Sizes",
    tex: String.raw`{\tiny a}\,{\scriptsize b}\,{\small c}\,{\normalsize d}\,{\large e}\,{\Large f}\,{\huge g}`,
  },
  { id: "tagged", label: "Tagged equation", tex: String.raw`e^{i\theta} = \cos\theta + i\sin\theta \tag{1}` },
];

// Inline formulas: accents (some drawn as SVG) and one face per weight and
// style of KaTeX's @font-face families.
const ACCENTS = String.raw`\hat{x}\;\vec{v}\;\bar{y}\;\tilde{n}\;\dot{a}\;\overline{AB}\;\widehat{xyz}`;
const FACES = String.raw`\mathbf{F} = m\mathbf{a},\ \mathit{if},\ \textbf{\textit{bi}},\ \boldsymbol{\alpha},\ \mathcal{L},\ \mathbb{R},\ \mathfrak{g},\ \mathscr{H},\ \mathsf{S},\ \mathtt{T}`;

const PRESETS = {
  binomial: String.raw`\binom{n}{k} = \frac{n!}{k!\,(n-k)!}`,
  array: String.raw`\left[\begin{array}{c|c} 1 & \frac{1}{2} \\ \hline 0 & \sqrt{2} \end{array}\right]`,
};

function toHtml(tex: string, displayMode: boolean): string {
  return katex.renderToString(tex, { displayMode, throwOnError: false });
}

function Inline({ id, tex }: { id: string; tex: string }) {
  const html = useMemo(() => toHtml(tex, false), [tex]);
  return <span className="inline" data-formula={id} dangerouslySetInnerHTML={{ __html: html }} />;
}

// The preview renders with throwOnError: false, which shows the source in
// red; this renders again with errors thrown to report the message.
function check(source: string): { ok: boolean; message: string } {
  if (source.trim() === "") return { ok: true, message: "Empty" };
  try {
    katex.renderToString(source, { throwOnError: true });
    return { ok: true, message: "Valid TeX" };
  } catch (error) {
    if (error instanceof katex.ParseError) return { ok: false, message: error.message };
    throw error;
  }
}

export function App() {
  const gallery = useMemo(() => GALLERY.map((formula) => ({ ...formula, html: toHtml(formula.tex, true) })), []);
  const [source, setSource] = useState(PRESETS.binomial);
  const status = useMemo(() => check(source), [source]);
  const preview = useRef<HTMLDivElement>(null);

  // katex.render builds the preview with createElement and style setters,
  // where the gallery goes through renderToString and innerHTML.
  useLayoutEffect(() => {
    if (preview.current) katex.render(source, preview.current, { displayMode: true, throwOnError: false });
  }, [source]);

  return (
    <main className="shell">
      <header className="header">
        <h1 className="title">KaTeX</h1>
        <p className="prose" data-testid="prose">
          Euler&apos;s identity <Inline id="euler" tex={String.raw`e^{i\pi} + 1 = 0`} /> links five constants, and a
          circle of radius <Inline id="radius" tex="r" /> has area <Inline id="area" tex={String.raw`A = \pi r^2`} />.
        </p>
      </header>
      <div className="panes">
        <section className="gallery" data-testid="gallery">
          {gallery.map(({ id, label, html }) => (
            <figure className={id === "tagged" ? "card wide" : "card"} key={id}>
              <figcaption className="label">{label}</figcaption>
              <div className="formula" data-formula={id} dangerouslySetInnerHTML={{ __html: html }} />
            </figure>
          ))}
          <p className="line">
            <span className="label">Accents</span> <Inline id="accents" tex={ACCENTS} />
          </p>
          <p className="line">
            <span className="label">Faces</span> <Inline id="faces" tex={FACES} />
          </p>
        </section>
        <section className="live">
          <div className="actions">
            <button type="button" data-testid="load-binomial" onClick={() => setSource(PRESETS.binomial)}>
              Binomial
            </button>
            <button type="button" data-testid="load-array" onClick={() => setSource(PRESETS.array)}>
              Array
            </button>
            <button type="button" data-testid="clear" onClick={() => setSource("")}>
              Clear
            </button>
          </div>
          <textarea
            className="editor"
            data-testid="editor"
            spellCheck={false}
            value={source}
            onChange={(event) => setSource(event.target.value)}
          />
          <div className="preview" data-testid="preview" ref={preview} />
          <p className={status.ok ? "status" : "status error"} data-testid="status">
            {status.message}
          </p>
        </section>
      </div>
    </main>
  );
}
