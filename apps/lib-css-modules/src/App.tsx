// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
import styles from "./App.module.css";
import buttons from "./Button.module.css";

const CARDS = [
  { id: "alpha", title: "Alpha", body: "Hashed class names keep these rules local.", tag: "local" },
  { id: "beta", title: "Beta", body: "composes brings in the shared surface.", tag: "composes" },
  { id: "gamma", title: "Gamma", body: "A global theme class swaps every token.", tag: ":global" },
] as const;

export function App() {
  const [dark, setDark] = useState(false);
  const [compact, setCompact] = useState(false);
  const [paused, setPaused] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);

  // The paused state lives on <body> as a plain global class.
  useEffect(() => {
    document.body.classList.toggle("is-paused", paused);
  }, [paused]);

  const shellClass = [styles.shell, dark ? "theme-dark" : "theme-light", compact ? styles.compact : ""]
    .filter(Boolean)
    .join(" ");
  const status = [
    dark ? "Dark" : "Light",
    compact ? "compact" : "comfortable",
    `${selected ?? "nothing"} selected`,
    ...(paused ? ["paused"] : []),
  ].join(" / ");

  return (
    <main className={shellClass} data-testid="shell">
      <header className={styles.header}>
        <div>
          <h1 className={styles.title}>CSS Modules</h1>
          <p className={styles.subtitle}>Hashed, composed and themed by class</p>
        </div>
        <button
          type="button"
          className={buttons.ghost}
          aria-pressed={dark}
          data-testid="toggle-theme"
          onClick={() => setDark((value) => !value)}
        >
          {dark ? "Light theme" : "Dark theme"}
        </button>
      </header>
      <section className={styles.grid}>
        {CARDS.map((card) => (
          <article
            key={card.id}
            className={selected === card.id ? `${styles.card} ${styles.selected}` : styles.card}
            data-testid={`card-${card.id}`}
            onClick={() => setSelected(card.id)}
          >
            <h2 className={styles.cardTitle}>{card.title}</h2>
            <p className={styles.cardBody}>{card.body}</p>
            <span className={styles.badge}>{card.tag}</span>
          </article>
        ))}
      </section>
      <div className={styles.toolbar}>
        <button
          type="button"
          className={buttons.primary}
          aria-pressed={compact}
          data-testid="toggle-compact"
          onClick={() => setCompact((value) => !value)}
        >
          {compact ? "Comfortable" : "Compact"}
        </button>
        <button
          type="button"
          className={buttons.danger}
          data-testid="toggle-paused"
          onClick={() => setPaused((value) => !value)}
        >
          {paused ? "Resume" : "Pause"}
        </button>
        <button type="button" className={buttons.ghost} data-testid="clear" onClick={() => setSelected(null)}>
          Clear selection
        </button>
      </div>
      <p className={styles.status} data-testid="status">
        {status}
      </p>
    </main>
  );
}
