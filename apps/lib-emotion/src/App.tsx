// SPDX-License-Identifier: MIT
import { css, Global, keyframes, ThemeProvider, type Theme } from "@emotion/react";
import styled from "@emotion/styled";
import { useState } from "react";
import { dark, light } from "./theme";

type Size = "sm" | "md" | "lg";

const SIZES: Record<Size, { padding: string; fontSize: number }> = {
  sm: { padding: "4px 10px", fontSize: 12 },
  md: { padding: "8px 14px", fontSize: 14 },
  lg: { padding: "12px 20px", fontSize: 16 },
};

// Style-only props stay off the DOM element.
const local = (...names: string[]) => ({ shouldForwardProp: (prop: string) => !names.includes(prop) });

const Button = styled("button", local("tone", "size"))<{ tone?: "primary" | "neutral"; size?: Size }>(
  ({ theme, tone = "neutral", size = "md" }) => ({
    font: "inherit",
    fontSize: SIZES[size].fontSize,
    fontWeight: 600,
    lineHeight: "20px",
    padding: SIZES[size].padding,
    borderRadius: theme.radius,
    border: `1px solid ${tone === "primary" ? theme.accent : theme.border}`,
    background: tone === "primary" ? theme.accent : theme.surface,
    color: tone === "primary" ? theme.onAccent : theme.fg,
    cursor: "pointer",
  }),
);

const Track = styled.div(({ theme }) => ({
  height: 12,
  margin: "10px 0 14px",
  borderRadius: 999,
  background: theme.track,
  overflow: "hidden",
}));

const Fill = styled("div", local("value"))<{ value: number }>(({ theme, value }) => ({
  width: `${value}%`,
  height: "100%",
  background: theme.accent,
}));

const enter = keyframes`
  from {
    opacity: 0;
    transform: translateY(16px);
  }
  to {
    opacity: 1;
    transform: translateY(0);
  }
`;

const shell = css`
  box-sizing: border-box;
  display: flex;
  flex-direction: column;
  gap: 16px;
  max-width: 560px;
  padding: 24px 32px;
`;

const row = css`
  display: flex;
  align-items: center;
  gap: 10px;
`;

const card = (theme: Theme) => css`
  padding: 16px 20px;
  border: 1px solid ${theme.border};
  border-radius: ${theme.radius}px;
  background: ${theme.surface};
  box-shadow: ${theme.shadow};

  h2 {
    margin: 0 0 12px;
    font-size: 15px;
    line-height: 20px;
  }
`;

const toast = (theme: Theme) => css`
  position: fixed;
  right: 24px;
  bottom: 24px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  width: 260px;
  padding: 12px 16px;
  border-radius: ${theme.radius}px;
  background: ${theme.fg};
  color: ${theme.bg};
  animation: ${enter} 180ms ease-out both;
`;

export function App() {
  const [theme, setTheme] = useState(light);
  const [size, setSize] = useState<Size>("md");
  const [progress, setProgress] = useState(30);
  const [toastState, setToastState] = useState<"hidden" | "entering" | "settled">("hidden");

  return (
    <ThemeProvider theme={theme}>
      <Global
        styles={(t: Theme) => ({
          body: {
            margin: 0,
            background: t.bg,
            color: t.fg,
            fontFamily: "system-ui, sans-serif",
          },
        })}
      />
      <main css={shell} data-testid="shell">
        <header css={[row, { justifyContent: "space-between" }]}>
          <div>
            <h1 css={{ margin: 0, fontSize: 22, lineHeight: "28px" }}>emotion</h1>
            <p css={(t: Theme) => ({ margin: "2px 0 0", fontSize: 13, color: t.muted })}>
              css prop, styled, keyframes, Global and theming
            </p>
          </div>
          <Button
            data-testid="toggle-theme"
            onClick={() => setTheme((current) => (current.name === "light" ? dark : light))}
          >
            {theme.name === "light" ? "Dark" : "Light"} theme
          </Button>
        </header>

        <section css={card} data-testid="buttons-card">
          <h2>Size from props</h2>
          <div css={[row, { marginBottom: 14 }]}>
            {(Object.keys(SIZES) as Size[]).map((value) => (
              <Button
                key={value}
                size="sm"
                tone={value === size ? "primary" : "neutral"}
                aria-pressed={value === size}
                data-testid={`size-${value}`}
                onClick={() => setSize(value)}
              >
                {value}
              </Button>
            ))}
          </div>
          <div css={row}>
            <Button tone="primary" size={size} data-testid="sample-primary">
              Primary {size}
            </Button>
            <Button size={size} data-testid="sample-neutral">
              Neutral {size}
            </Button>
          </div>
        </section>

        <section css={card} data-testid="progress-card">
          <h2 data-testid="progress-label">Progress {progress}%</h2>
          <Track>
            <Fill value={progress} data-testid="fill" />
          </Track>
          <div css={row}>
            <Button data-testid="more" onClick={() => setProgress((value) => Math.min(100, value + 10))}>
              +10%
            </Button>
            <Button data-testid="notify" tone="primary" onClick={() => setToastState("entering")}>
              Notify
            </Button>
          </div>
        </section>
      </main>
      {toastState !== "hidden" && (
        <div
          css={toast}
          role="status"
          data-testid="toast"
          data-state={toastState}
          onAnimationEnd={() => setToastState("settled")}
        >
          <span>Saved at {progress}%</span>
          <Button size="sm" data-testid="dismiss" onClick={() => setToastState("hidden")}>
            Dismiss
          </Button>
        </div>
      )}
    </ThemeProvider>
  );
}
