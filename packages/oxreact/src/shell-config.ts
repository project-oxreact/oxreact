// SPDX-License-Identifier: MIT

export interface OxreactFileAssociation {
  name: string;
  extensions: string[];
  mimeType: string;
  role?: "Viewer" | "Editor";
  uti?: string;
}

export interface OxreactShellConfig {
  urlSchemes?: string[];
  fileAssociations?: OxreactFileAssociation[];
  singleInstance?: boolean;
  windowState?: boolean;
}

export interface ResolvedShellConfig {
  urlSchemes: string[];
  fileAssociations: (OxreactFileAssociation & {role: "Viewer" | "Editor"})[];
  singleInstance: boolean;
  windowState: boolean;
}

function fields(value: unknown, names: string[], path: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new TypeError(path + " must be an object");
  }
  for (const key of Object.keys(value)) {
    if (!names.includes(key)) throw new TypeError("unknown " + path + " field " + key);
  }
  return value as Record<string, unknown>;
}

function list(value: unknown, path: string): unknown[] {
  if (!Array.isArray(value)) throw new TypeError(path + " must be an array");
  return value;
}

function uniqueToken(value: unknown, pattern: RegExp, seen: Set<string>, path: string): string {
  if (typeof value !== "string" || value.length > 255 || !pattern.test(value)) {
    throw new TypeError("invalid " + path);
  }
  const token = value.toLowerCase();
  if (seen.has(token)) throw new TypeError("duplicate or reserved " + path + " " + token);
  seen.add(token);
  return token;
}

export function resolveShellConfig(input: unknown): ResolvedShellConfig {
  const {urlSchemes = [], fileAssociations = [], singleInstance, windowState = false} =
    fields(input, ["urlSchemes", "fileAssociations", "singleInstance", "windowState"], "shell");
  const schemes = new Set(["about", "blob", "data", "file", "ftp", "http", "https", "javascript", "mailto", "oxreact", "ws", "wss"]);
  const urls = list(urlSchemes, "shell.urlSchemes").map(value =>
    uniqueToken(value, /^[a-z][a-z0-9+.\-]*$/i, schemes, "shell.urlSchemes entry"));
  const extensions = new Set<string>();
  const associations = list(fileAssociations, "shell.fileAssociations").map((value): ResolvedShellConfig["fileAssociations"][number] => {
    const {name, mimeType, extensions: exts, uti, role = "Viewer"} =
      fields(value, ["name", "extensions", "mimeType", "uti", "role"], "shell.fileAssociations");
    if (typeof name !== "string" || !name.trim() || Buffer.byteLength(name) > 255 || /\p{Cc}/u.test(name)) {
      throw new TypeError("invalid shell.fileAssociations name");
    }
    const parts = typeof mimeType === "string" ? mimeType.split("/") : [];
    if (typeof mimeType !== "string" || parts.length !== 2 ||
        !parts.every(s => /^[a-z0-9][a-z0-9!#$&^_.+\-]{0,126}$/i.test(s))) {
      throw new TypeError("invalid shell.fileAssociations MIME type");
    }
    if (uti !== undefined && (typeof uti !== "string" || uti.length > 255 || !uti.includes(".") ||
        !uti.split(".").every(s => /^[a-z0-9][a-z0-9-]*$/i.test(s)))) {
      throw new TypeError("invalid shell.fileAssociations UTI");
    }
    if (role !== "Viewer" && role !== "Editor") throw new TypeError("invalid shell.fileAssociations role");
    const normalized = list(exts, "extensions").map(ext =>
      uniqueToken(ext, /^[a-z0-9][a-z0-9_+\-]*$/i, extensions, "shell.fileAssociations extension"));
    if (!normalized.length) throw new TypeError("shell.fileAssociations requires at least one extension per type");
    return {name, mimeType: mimeType.toLowerCase(), extensions: normalized, role, ...(uti !== undefined && {uti})};
  });
  const associated = urls.length > 0 || associations.length > 0;
  if (singleInstance !== undefined && typeof singleInstance !== "boolean") throw new TypeError("invalid shell.singleInstance");
  if (associated && singleInstance === false) throw new TypeError("shell.singleInstance must be true for URL schemes and file associations");
  if (typeof windowState !== "boolean") throw new TypeError("invalid shell.windowState");
  return {urlSchemes: urls, fileAssociations: associations, singleInstance: singleInstance ?? associated, windowState};
}
