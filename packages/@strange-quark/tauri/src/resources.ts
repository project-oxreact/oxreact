// SPDX-License-Identifier: MIT
/** One Tauri resource-id namespace for the installed document's plugins. */
export class Resources {
  private next = 1;
  private entries = new Map<number, { close: () => Promise<void>; pending?: Promise<void> }>();

  add(close: () => Promise<void>): number {
    const rid = this.next++;
    this.entries.set(rid, { close });
    return rid;
  }

  async close(rid: number): Promise<void> {
    const entry = this.entries.get(rid);
    if (!entry) throw new Error(`Invalid resource id ${rid}`);
    entry.pending ??= entry.close().then(
      () => { this.entries.delete(rid); },
      error => { entry.pending = undefined; throw error; },
    );
    return entry.pending;
  }
}
