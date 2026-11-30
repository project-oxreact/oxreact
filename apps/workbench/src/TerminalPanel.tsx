// SPDX-License-Identifier: MIT
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef } from "react";
import { handles } from "./debug";
import { Shell } from "./shell";
import type { Workspace } from "./workspace";

interface Props {
  workspace: Workspace;
  onResize(cols: number, rows: number): void;
}

/** xterm.js connected to the in-app shell, sized to its panel by the fit addon. */
export function TerminalPanel({ workspace, onResize }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const resize = useRef(onResize);
  resize.current = onResize;

  useEffect(() => {
    const terminal = new Terminal({
      fontFamily: "monospace",
      fontSize: 13,
      cursorBlink: false,
      scrollback: 1000,
      theme: { background: "#181818", foreground: "#cccccc", cursor: "#cccccc" },
    });
    const fit = new FitAddon();
    terminal.loadAddon(fit);
    terminal.open(host.current!);
    handles.terminal = terminal;

    const write = (data: string) => {
      handles.pendingWrites++;
      terminal.write(data, () => {
        handles.pendingWrites--;
      });
    };
    const shell = new Shell({
      write,
      files: () => workspace.paths(),
      read: (path) => workspace.read(path),
    });
    const input = terminal.onData((data) => shell.input(data));
    const resized = terminal.onResize(({ cols, rows }) => resize.current(cols, rows));
    const observer = new ResizeObserver(() => fit.fit());
    observer.observe(host.current!);
    fit.fit();
    resize.current(terminal.cols, terminal.rows);
    shell.start();

    return () => {
      observer.disconnect();
      input.dispose();
      resized.dispose();
      handles.terminal = null;
      terminal.dispose();
    };
  }, [workspace]);

  return <div ref={host} className="wb-terminal" data-testid="terminal" />;
}
