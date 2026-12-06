// SPDX-License-Identifier: MIT
import { invoke, listen } from "strange-quark/native";

async function run() {
  const changed = new Promise<string>(resolve => {
    const stop = listen("sample:changed", value => { stop(); resolve(value); });
  });
  const greeting: string = await invoke("sample", "greet", { name: "release" });
  let rejection: unknown;
  try {
    await invoke("sample", "greet", { name: "" });
  } catch (error) {
    rejection = error;
  }
  document.querySelector("#status")!.textContent = JSON.stringify([greeting, await changed, rejection]);
}

void run();
