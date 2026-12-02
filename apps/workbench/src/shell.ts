// SPDX-License-Identifier: MIT
// A small deterministic shell for the terminal panel. There is no PTY: the
// terminal's input goes to `input()`, which edits one line, keeps a history
// and runs a few built-in commands over the workspace's files.

export interface ShellHost {
  write(data: string): void;
  files(): string[];
  read(path: string): string | undefined;
}

const PROMPT = "\x1b[1;32mbeacon\x1b[0m:\x1b[1;34m~\x1b[0m$ ";

const HELP = [
  "Commands:",
  "  help            show this list",
  "  ls [dir]        list files in the in-memory workspace",
  "  cat <file>      print a file's live contents",
  "  echo <text>     print text",
  "  history         list earlier commands",
  "  clear           clear the screen",
  "Keys: Left/Right/Home/End edit the line, Up/Down recall history, Ctrl+C cancels.",
];

export class Shell {
  #line = "";
  #cursor = 0;
  #history: string[] = [];
  #historyIndex = 0;
  #draft = "";

  constructor(private readonly host: ShellHost) {}

  start(): void {
    this.host.write("Workbench shell (in-memory files, not a PTY). Type \x1b[1mhelp\x1b[0m for commands.\r\n");
    this.host.write(PROMPT);
  }

  /** Handles what the terminal sends: typed text, control keys and escape sequences. */
  input(data: string): void {
    let i = 0;
    while (i < data.length) {
      if (data[i] === "\x1b" && (data[i + 1] === "[" || data[i + 1] === "O")) {
        let end = i + 2;
        while (end < data.length && !/[A-Za-z~]/.test(data[end])) end++;
        this.#escape(data.slice(i + 1, end + 1));
        i = end + 1;
        continue;
      }
      const ch = data[i++];
      switch (ch) {
        case "\r":
          this.#submit();
          break;
        case "\x7f":
        case "\b":
          if (this.#cursor > 0) {
            this.#line = this.#line.slice(0, this.#cursor - 1) + this.#line.slice(this.#cursor);
            this.#cursor--;
            this.#redraw();
          }
          break;
        case "\x03":
          this.host.write("^C\r\n" + PROMPT);
          this.#reset();
          break;
        case "\x01":
          this.#moveTo(0);
          break;
        case "\x05":
          this.#moveTo(this.#line.length);
          break;
        default:
          if (ch >= " ") {
            this.#line = this.#line.slice(0, this.#cursor) + ch + this.#line.slice(this.#cursor);
            this.#cursor++;
            if (this.#cursor === this.#line.length) this.host.write(ch);
            else this.#redraw();
          }
      }
    }
  }

  #escape(sequence: string): void {
    switch (sequence) {
      case "[A":
      case "OA":
        this.#recall(-1);
        break;
      case "[B":
      case "OB":
        this.#recall(1);
        break;
      case "[C":
      case "OC":
        this.#moveTo(this.#cursor + 1);
        break;
      case "[D":
      case "OD":
        this.#moveTo(this.#cursor - 1);
        break;
      case "[H":
      case "OH":
      case "[1~":
        this.#moveTo(0);
        break;
      case "[F":
      case "OF":
      case "[4~":
        this.#moveTo(this.#line.length);
        break;
      case "[3~":
        if (this.#cursor < this.#line.length) {
          this.#line = this.#line.slice(0, this.#cursor) + this.#line.slice(this.#cursor + 1);
          this.#redraw();
        }
        break;
    }
  }

  #moveTo(position: number): void {
    const next = Math.max(0, Math.min(this.#line.length, position));
    if (next < this.#cursor) this.host.write(`\x1b[${this.#cursor - next}D`);
    else if (next > this.#cursor) this.host.write(`\x1b[${next - this.#cursor}C`);
    this.#cursor = next;
  }

  #recall(step: number): void {
    if (this.#history.length === 0) return;
    if (this.#historyIndex === this.#history.length) this.#draft = this.#line;
    const index = Math.max(0, Math.min(this.#history.length, this.#historyIndex + step));
    if (index === this.#historyIndex) return;
    this.#historyIndex = index;
    this.#line = index === this.#history.length ? this.#draft : this.#history[index];
    this.#cursor = this.#line.length;
    this.#redraw();
  }

  /** Rewrites the prompt line and puts the cursor back where it was. */
  #redraw(): void {
    let out = "\r" + PROMPT + this.#line + "\x1b[K";
    const back = this.#line.length - this.#cursor;
    if (back > 0) out += `\x1b[${back}D`;
    this.host.write(out);
  }

  #reset(): void {
    this.#line = "";
    this.#cursor = 0;
    this.#draft = "";
    this.#historyIndex = this.#history.length;
  }

  #submit(): void {
    const command = this.#line.trim();
    this.host.write("\r\n");
    if (command) {
      this.#history.push(command);
      const output = this.#run(command);
      if (output.length > 0) this.host.write(output.join("\r\n") + "\r\n");
    }
    this.host.write(PROMPT);
    this.#reset();
  }

  #run(command: string): string[] {
    const [name, ...args] = command.split(/\s+/);
    switch (name) {
      case "help":
        return HELP;
      case "ls": {
        const prefix = args[0] ? args[0].replace(/\/+$/, "") + "/" : "";
        const matching = this.host.files().filter((path) => !prefix || path.startsWith(prefix));
        if (matching.length === 0) return [`ls: ${args[0]}: No such file or directory`];
        return matching.map((path) => {
          const size = String(this.host.read(path)?.length ?? 0).padStart(5);
          return `${size}  ${path}`;
        });
      }
      case "cat": {
        if (args.length === 0) return ["cat: missing file operand"];
        return args.flatMap((path) => {
          const text = this.host.read(path);
          if (text === undefined) return [`cat: ${path}: No such file`];
          return text.replace(/\n$/, "").split("\n");
        });
      }
      case "echo":
        return [args.join(" ")];
      case "history":
        return this.#history.map((entry, index) => `${String(index + 1).padStart(4)}  ${entry}`);
      case "clear":
        this.host.write("\x1b[2J\x1b[3J\x1b[H");
        return [];
      default:
        return [`${name}: command not found`];
    }
  }
}
