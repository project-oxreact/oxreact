// SPDX-License-Identifier: MIT
import { invoke, listen, type NativeErrors } from "strange-quark/native";

async function calls() {
  const page = await invoke("docs", "save.page", { newPage: { inputTitle: "Draft" }, label: null });
  const title: string = page.title;
  const revision: number = page.revision;
  // @ts-expect-error an input-only field is absent from the result
  page.inputTitle;
  const unit: null = await invoke("docs", "ping");
  await invoke("docs", "ping", {});
  const preview: number | null = await invoke("docs", "preview");
  await invoke("docs", "preview", { pageId: null });
  await invoke("docs", "echo", { value: [null, { numeric: 42, flag: false }] });
  const typedError: NativeErrors["docs"]["save.page"] = { kind: "missing", id: "draft" };
  const stop: () => void = listen('page:"changed"', event => event.title.toUpperCase());

  const uncertain = Math.random() > 0.5 ? "save.page" : "ping";
  // @ts-expect-error arguments cannot be omitted while the command may require them
  await invoke("docs", uncertain);
  // @ts-expect-error disabled module
  await invoke("hidden", "ping");
  // @ts-expect-error misspelled command
  await invoke("docs", "save");
  // @ts-expect-error required arguments
  await invoke("docs", "save.page");
  // @ts-expect-error output name cannot stand in for the input name
  await invoke("docs", "save.page", { newPage: { title: "Draft" } });
  // @ts-expect-error injected state and app handles are outside the argument object
  await invoke("docs", "save.page", { newPage: { inputTitle: "" }, app: {} });
  // @ts-expect-error no arguments for ping
  await invoke("docs", "ping", { typo: true });
  // @ts-expect-error recursive JSON excludes functions
  await invoke("docs", "echo", { value: { fn: () => 1 } });
  // @ts-expect-error only declared events
  listen("unknown", () => {});
  // @ts-expect-error the app disabled default crate features
  listen("unwanted-default-event", () => {});
  // @ts-expect-error event callbacks receive the serialized shape
  listen('page:"changed"', event => event.inputTitle);
  // @ts-expect-error declared error payload has a string ID
  const invalid: NativeErrors["docs"]["save.page"] = { kind: "missing", id: 123 };
  return { title, revision, unit, preview, typedError, stop };
}
