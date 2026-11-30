// SPDX-License-Identifier: MIT
import "@emotion/react";

export type AppTheme = {
  name: "light" | "dark";
  bg: string;
  fg: string;
  muted: string;
  surface: string;
  border: string;
  track: string;
  accent: string;
  onAccent: string;
  radius: number;
  shadow: string;
};

declare module "@emotion/react" {
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  export interface Theme extends AppTheme {}
}

export const light: AppTheme = {
  name: "light",
  bg: "#f5f3ff",
  fg: "#1e1b4b",
  muted: "#6b7280",
  surface: "#ffffff",
  border: "#ddd6fe",
  track: "#ede9fe",
  accent: "#7c3aed",
  onAccent: "#ffffff",
  radius: 10,
  shadow: "0 4px 14px rgba(76, 29, 149, 0.12)",
};

export const dark: AppTheme = {
  name: "dark",
  bg: "#1e1b4b",
  fg: "#ede9fe",
  muted: "#a5b4fc",
  surface: "#312e81",
  border: "#4338ca",
  track: "#3730a3",
  accent: "#f472b6",
  onAccent: "#1e1b4b",
  radius: 4,
  shadow: "0 4px 14px rgba(0, 0, 0, 0.45)",
};
