// SPDX-License-Identifier: MIT
import { useState, type FormEvent } from "react";
import styled, { createGlobalStyle, css, ThemeProvider } from "styled-components";

type Palette = {
  name: "light" | "dark";
  bg: string;
  fg: string;
  muted: string;
  surface: string;
  border: string;
  inputBg: string;
  accent: string;
  onAccent: string;
};

declare module "styled-components" {
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  export interface DefaultTheme extends Palette {}
}

const LIGHT: Palette = {
  name: "light",
  bg: "#f0fdfa",
  fg: "#134e4a",
  muted: "#5f7f7c",
  surface: "#ffffff",
  border: "#99f6e4",
  inputBg: "#ffffff",
  accent: "#0d9488",
  onAccent: "#ffffff",
};

const DARK: Palette = {
  name: "dark",
  bg: "#042f2e",
  fg: "#ccfbf1",
  muted: "#7fb5ae",
  surface: "#134e4a",
  border: "#115e59",
  inputBg: "#0f3d3a",
  accent: "#fbbf24",
  onAccent: "#042f2e",
};

const GlobalStyle = createGlobalStyle`
  body {
    margin: 0;
    background: ${({ theme }) => theme.bg};
    color: ${({ theme }) => theme.fg};
    font-family: system-ui, sans-serif;
  }
`;

const Page = styled.main`
  box-sizing: border-box;
  display: flex;
  flex-direction: column;
  gap: 16px;
  max-width: 600px;
  padding: 24px 32px;
`;

const Header = styled.header`
  display: flex;
  align-items: center;
  justify-content: space-between;

  h1 {
    margin: 0;
    font-size: 22px;
    line-height: 28px;
  }

  p {
    margin: 2px 0 0;
    font-size: 13px;
    color: ${({ theme }) => theme.muted};
  }
`;

const Panel = styled.section`
  padding: 16px 20px;
  border: 1px solid ${({ theme }) => theme.border};
  border-radius: 12px;
  background: ${({ theme }) => theme.surface};

  h2 {
    margin: 0 0 12px;
    font-size: 15px;
    line-height: 20px;
  }
`;

const Button = styled.button.attrs({ type: "button" })<{ $variant?: "solid" | "outline" }>`
  font: inherit;
  font-size: 14px;
  font-weight: 600;
  line-height: 20px;
  padding: 7px 14px;
  border-radius: 8px;
  cursor: pointer;
  ${({ $variant = "solid", theme }) =>
    $variant === "solid"
      ? css`
          border: 1px solid ${theme.accent};
          background: ${theme.accent};
          color: ${theme.onAccent};
        `
      : css`
          border: 1px dashed ${theme.accent};
          background: transparent;
          color: ${theme.accent};
        `}
`;

// attrs chain: the submit button extends Button and overrides its type.
const SubmitButton = styled(Button).attrs({ type: "submit" })``;

const Input = styled.input.attrs<{ $invalid?: boolean }>((props) => ({
  type: "text",
  spellCheck: false,
  autoComplete: "off",
  placeholder: "New tag",
  "aria-invalid": props.$invalid ? "true" : undefined,
}))`
  flex: 1;
  min-width: 0;
  font: inherit;
  font-size: 14px;
  line-height: 20px;
  padding: 7px 10px;
  border-radius: 8px;
  border: 1px solid ${({ $invalid, theme }) => ($invalid ? "#dc2626" : theme.border)};
  background: ${({ theme }) => theme.inputBg};
  color: inherit;
`;

const Form = styled.form`
  display: flex;
  gap: 10px;
  margin-bottom: 14px;
`;

const Tags = styled.ul`
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
  margin: 0;
  padding: 0;
  list-style: none;
`;

// One new rule per hue: styled-components inserts it with insertRule.
const Tag = styled.li<{ $hue: number }>`
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 4px 6px 4px 10px;
  border-radius: 999px;
  font-size: 13px;
  line-height: 18px;
  background: hsl(${({ $hue }) => $hue} 70% 88%);
  color: hsl(${({ $hue }) => $hue} 60% 22%);
`;

const Remove = styled.button.attrs({ type: "button" })`
  width: 18px;
  height: 18px;
  padding: 0;
  border: 0;
  border-radius: 50%;
  background: rgba(0, 0, 0, 0.12);
  color: inherit;
  font: 700 12px/18px system-ui, sans-serif;
  cursor: pointer;
`;

type Item = { id: number; label: string; hue: number };

const hueFor = (id: number) => (id * 67 + 170) % 360;

export function App() {
  const [palette, setPalette] = useState(LIGHT);
  const [variant, setVariant] = useState<"solid" | "outline">("solid");
  const [draft, setDraft] = useState("");
  const [invalid, setInvalid] = useState(false);
  const [items, setItems] = useState<Item[]>([
    { id: 1, label: "react", hue: hueFor(1) },
    { id: 2, label: "css", hue: hueFor(2) },
  ]);
  const [nextId, setNextId] = useState(3);

  function add(event: FormEvent) {
    event.preventDefault();
    const label = draft.trim();
    if (!label) {
      setInvalid(true);
      return;
    }
    setItems((current) => [...current, { id: nextId, label, hue: hueFor(nextId) }]);
    setNextId((id) => id + 1);
    setDraft("");
    setInvalid(false);
  }

  return (
    <ThemeProvider theme={palette}>
      <GlobalStyle />
      <Page data-testid="page">
        <Header>
          <div>
            <h1>styled-components</h1>
            <p>attrs, props, createGlobalStyle and ThemeProvider</p>
          </div>
          <Button
            $variant="outline"
            data-testid="toggle-theme"
            onClick={() => setPalette((current) => (current.name === "light" ? DARK : LIGHT))}
          >
            {palette.name === "light" ? "Dark" : "Light"} theme
          </Button>
        </Header>
        <Panel data-testid="tags-panel">
          <h2 data-testid="tag-count">
            {items.length} tag{items.length === 1 ? "" : "s"}
          </h2>
          <Form onSubmit={add} data-testid="form">
            <Input
              $invalid={invalid}
              data-testid="input"
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
            />
            <SubmitButton $variant={variant} data-testid="add">
              Add
            </SubmitButton>
          </Form>
          <Tags data-testid="tags">
            {items.map((item) => (
              <Tag key={item.id} $hue={item.hue} data-testid={`tag-${item.label}`}>
                {item.label}
                <Remove
                  aria-label={`Remove ${item.label}`}
                  data-testid={`remove-${item.label}`}
                  onClick={() => setItems((current) => current.filter((other) => other.id !== item.id))}
                >
                  ×
                </Remove>
              </Tag>
            ))}
          </Tags>
        </Panel>
        <Panel>
          <h2>Variant</h2>
          <Button
            $variant={variant === "solid" ? "outline" : "solid"}
            data-testid="toggle-variant"
            onClick={() => setVariant((current) => (current === "solid" ? "outline" : "solid"))}
          >
            Make Add {variant === "solid" ? "outline" : "solid"}
          </Button>
        </Panel>
      </Page>
    </ThemeProvider>
  );
}
