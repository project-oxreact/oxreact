// SPDX-License-Identifier: MIT
// Configuration types, defineConfig helper, and config loader for oxreact.config.{ts,mjs,js,json}.

import {resolveShellConfig, type ResolvedShellConfig, type OxreactShellConfig} from "./shell-config.js";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

export interface OxreactWindowConfig {
  title?: string;
  width?: number;
  height?: number;
  resizable?: boolean;
  /** Optional PNG override for the runtime window/taskbar icon (defaults to top-level `icon`). */
  icon?: string;
}

export interface OxreactBuildConfig {
  /** Shell command to run the app's own build (default: auto-detected yarn or npm run build). */
  command?: string;
  /** Extra environment variables passed to the app's build command. */
  env?: Record<string, string>;
  /** Built web output directory relative to project root (default: auto-detect dist/ then build/). */
  distDir?: string;
  /** Entry HTML file relative to distDir (default: index.html). */
  entryHtml?: string;
  /** Include .map sourcemap files in the .oxpak archive (default: false). */
  includeSourcemaps?: boolean;
  /** Enable developer and test hooks in the built application (default: false). */
  developerHooks?: boolean;
  /** Path to the prebuilt oxreact-runtime binary. */
  runtime?: string;
  /** Output binary path relative to project root (default: dist/<name>). */
  out?: string;
}

export interface OxreactAssetConfig {
  /** Absolute pack path the app requests, e.g. "/assets/Font-Bold.woff2". */
  path: string;
  /** File to read the bytes from, relative to the config file's directory. */
  file: string;
}

export interface OxreactNetworkConfig {
  /** Allowed external origins or host patterns for runtime fetch/WebSocket. */
  allow?: string[];
}

export interface OxreactNativeConfig {
  /**
   * The app's native module crate: a Rust library whose `modules()` returns
   * `Vec<oxreact_native::Module>`. `oxreact build` links it into an app runtime.
   */
  crate?: string;
  /** Native modules the app may call; calls to any other module fail. */
  modules?: string[];
  /** Override the pinned release source with a local checkout, ahead of OXREACT_SOURCE_DIR. */
  oxreactSource?: string;
  /** Cargo features of the native crate to enable. */
  features?: string[];
  /** Whether the native crate's default features stay on (default: true). */
  defaultFeatures?: boolean;
}

export interface OxreactPrelude {
  /**
   * A classic script run before the app's own scripts: a path relative to the
   * project (`./`, `../`, absolute), or a path inside an installed package
   * (`@scope/pkg/dist/file.js`).
   */
  file: string;
  /** Globals assigned before the script runs, as `globalThis[name] = value`. */
  globals?: Record<string, unknown>;
}

export interface OxreactDistributionConfig {
  identifier?: string;
  version?: string;
  displayName?: string;
  publisher?: string;
  licenseFile?: string;
  categories?: string[];
  macOS?: { buildNumber?: string };
  signing?: { macOS?: { identity?: string; notaryProfile?: string }; windows?: { thumbprint?: string; timestampUrl?: string } };
}

function validateDistribution(d: OxreactDistributionConfig): void {
  if (!d || typeof d !== "object" || Array.isArray(d)) {
    throw new TypeError("oxreact.config.distribution must be an object");
  }
  const id = d.identifier;
  if (id !== undefined && (typeof id !== "string" || id.length > 128 || /[^A-Za-z0-9.-]/.test(id) || !id.includes(".") ||
      !id.split(".").every(s => /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/i.test(s)))) {
    throw new TypeError("distribution.identifier must be a dotted ASCII app ID of at most 128 characters");
  }
  if (d.version !== undefined) {
    const match = typeof d.version === "string" &&
      /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/.exec(d.version);
    if (!match || match[0] !== d.version || match.slice(1, 4).some(n => BigInt(n) > 0xffffffffffffffffn) ||
        match[4]?.split(".").some(n => /^0\d+$/.test(n))) {
      throw new TypeError("distribution.version must be a full SemVer version");
    }
  }
  for (const key of ["displayName", "publisher", "licenseFile"] as const) {
    const value = d[key];
    if (value !== undefined && (typeof value !== "string" || !value.trim() || /\p{Cc}/u.test(value))) {
      throw new TypeError(`distribution.${key} must contain nonempty single-line text`);
    }
  }
  if (d.categories !== undefined && (!Array.isArray(d.categories) || !d.categories.length ||
      !d.categories.every(token => typeof token === "string" && token.length > 0 && !/[^A-Za-z0-9-]/.test(token)))) {
    throw new TypeError("distribution.categories must be a nonempty list of desktop category tokens");
  }
  if (d.macOS !== undefined && (!d.macOS || typeof d.macOS !== "object" || Array.isArray(d.macOS))) {
    throw new TypeError("distribution.macOS must be an object");
  }
  if (d.signing !== undefined) {
    if (!d.signing || typeof d.signing !== "object" || Array.isArray(d.signing)) {
      throw new TypeError("distribution.signing must be an object");
    }
    const win = d.signing.windows;
    if (win !== undefined) {
      if (!win || typeof win !== "object" || Array.isArray(win) ||
          Object.keys(win).some(key => !["thumbprint", "timestampUrl"].includes(key))) {
        throw new TypeError("invalid distribution.signing.windows");
      }
      if (win.thumbprint !== undefined && (typeof win.thumbprint !== "string" || win.thumbprint.length !== 40 || !/^[a-f0-9]{40}$/i.test(win.thumbprint))) {
        throw new TypeError("invalid distribution.signing.windows.thumbprint");
      }
      if (win.timestampUrl !== undefined) {
        const url = typeof win.timestampUrl === "string" && URL.canParse(win.timestampUrl) && new URL(win.timestampUrl);
        if (!url || url.protocol !== "https:" || url.username || url.password || url.hash || /[\s\p{Cc}]/u.test(win.timestampUrl)) {
          throw new TypeError("invalid distribution.signing.windows.timestampUrl");
        }
      }
    }
    const mac = d.signing.macOS;
    if (mac !== undefined) {
      if (!mac || typeof mac !== "object" || Array.isArray(mac)) throw new TypeError("distribution.signing.macOS must be an object");
      for (const [key, value] of Object.entries(mac)) {
        if (!["identity", "notaryProfile"].includes(key) || typeof value !== "string" || !value.trim() || value.startsWith("-") || /\p{Cc}/u.test(value)) {
          throw new TypeError(`invalid distribution.signing.macOS.${key}`);
        }
      }
    }
  }
  const build = d.macOS?.buildNumber;
  if (build !== undefined && (typeof build !== "string" || /[^.0-9]/.test(build) || !/^\d+(?:\.\d+){0,2}$/.test(build) ||
      build.split(".").some(n => BigInt(n) > 0xffffffffffffffffn))) {
    throw new TypeError("distribution.macOS.buildNumber must have one to three numeric components");
  }
}

/** The most public keys an app can accept. */
export const MAX_UPDATER_PUBLIC_KEYS = 4;

export interface OxreactUpdaterConfig {
  /** HTTPS URL of the release manifest JSON (`latest.json`). */
  endpoint: string;
  /** One prefixed ML-DSA-65 public key (`ml-dsa-65:<base64>`). Give this or `publicKeys`, not both. */
  publicKey?: string;
  /**
   * One to four prefixed ML-DSA-65 public keys. A release signed by any one of
   * them is accepted, so a backup key can take over from the primary.
   */
  publicKeys?: string[];
}

function validateUpdaterKey(value: unknown, name: string): string {
  if (typeof value !== "string" || !value.trim().startsWith("ml-dsa-65:")) {
    throw new TypeError(`oxreact.config.updater.${name} must start with 'ml-dsa-65:'`);
  }
  const key = value.trim();
  const raw = key.slice("ml-dsa-65:".length);
  const decoded = Buffer.from(raw, "base64");
  if (decoded.length !== 1952 || decoded.toString("base64").replace(/=+$/, "") !== raw.replace(/=+$/, "")) {
    throw new TypeError(`oxreact.config.updater.${name} must be a valid 1952-byte base64 ML-DSA-65 public key`);
  }
  return key;
}

/** The accepted keys of an `updater` section, checked and in order. */
function updaterKeys(u: OxreactUpdaterConfig): string[] {
  if (u.publicKey !== undefined && u.publicKeys !== undefined) {
    throw new TypeError("oxreact.config.updater takes publicKey or publicKeys, not both");
  }
  if (u.publicKeys === undefined) {
    if (u.publicKey === undefined) throw new TypeError("oxreact.config.updater needs publicKey or publicKeys");
    return [validateUpdaterKey(u.publicKey, "publicKey")];
  }
  if (!Array.isArray(u.publicKeys) || u.publicKeys.length === 0) {
    throw new TypeError("oxreact.config.updater.publicKeys must list at least one key");
  }
  if (u.publicKeys.length > MAX_UPDATER_PUBLIC_KEYS) {
    throw new TypeError(`oxreact.config.updater.publicKeys lists at most ${MAX_UPDATER_PUBLIC_KEYS} keys`);
  }
  const keys = u.publicKeys.map((key, index) => validateUpdaterKey(key, `publicKeys[${index}]`));
  keys.forEach((key, index) => {
    if (keys.indexOf(key) !== index) {
      throw new TypeError(`oxreact.config.updater.publicKeys[${index}] repeats an earlier key`);
    }
  });
  return keys;
}

function validateUpdater(u: OxreactUpdaterConfig): void {
  if (!u || typeof u !== "object" || Array.isArray(u)) {
    throw new TypeError("oxreact.config.updater must be an object");
  }
  if (typeof u.endpoint !== "string" || !u.endpoint.trim()) {
    throw new TypeError("oxreact.config.updater.endpoint must be a non-empty https:// URL");
  }
  let parsed: URL;
  try {
    parsed = new URL(u.endpoint.trim());
  } catch {
    throw new TypeError("oxreact.config.updater.endpoint must be a valid https:// URL");
  }
  if (parsed.protocol !== "https:" || !parsed.hostname) {
    throw new TypeError("oxreact.config.updater.endpoint must use https://");
  }
  if (parsed.username || parsed.password) {
    throw new TypeError("oxreact.config.updater.endpoint must not contain credentials");
  }
  updaterKeys(u);
}

export interface OxreactConfig {
  /** Save crash reports locally (default true). */
  crashReports?: boolean;
  distribution?: OxreactDistributionConfig;
  shell?: OxreactShellConfig;
  updater?: OxreactUpdaterConfig;
  primaryWindowLabel?: string;
  name?: string;
  /** App icon file relative to the config file (PNG recommended; `.icns` and `.ico` pass through). */
  icon?: string;
  /** Extra files packed at exact paths the app build did not emit. */
  assets?: OxreactAssetConfig[];
  window?: OxreactWindowConfig;
  build?: OxreactBuildConfig;
  network?: OxreactNetworkConfig;
  native?: OxreactNativeConfig;
  /** Scripts run before the app's, in order; optional packages provide them. */
  preludes?: OxreactPrelude[];
}

export interface ResolvedOxreactConfig {
  crashReports?: boolean;
  distribution: {
    identifier: string;
    version: string;
    displayName: string;
    publisher: string | null;
    licenseFile: string | null;
    categories: string[];
    macOS: { buildNumber: string };
    signing?: OxreactDistributionConfig["signing"];
  };
  shell?: ResolvedShellConfig;
  updater?: OxreactUpdaterConfig;
  name: string;
  icon: string | null;
  configPath: string | null;
  window: {
    label?: string;
    title: string;
    width: number;
    height: number;
    resizable: boolean;
    icon: string | null;
  };
  build: {
    command: string | null;
    env: Record<string, string>;
    distDir: string | null;
    entryHtml: string;
    includeSourcemaps: boolean;
    developerHooks: boolean;
    runtime: string | null;
    out: string | null;
  };
  network: {
    allow: string[];
  };
  assets: OxreactAssetConfig[];
}

const CONFIG_FILENAMES = [
  "oxreact.config.ts",
  "oxreact.config.mjs",
  "oxreact.config.js",
  "oxreact.config.json",
] as const;

/**
 * Identity helper providing strict TypeScript autocompletion and runtime validation
 * for `oxreact.config.ts` files.
 */
export function defineConfig(config: OxreactConfig): OxreactConfig {
  validateConfig(config);
  return config;
}

export function validateConfig(config: unknown): asserts config is OxreactConfig {
  if (typeof config !== "object" || config === null || Array.isArray(config)) {
    throw new TypeError("oxreact.config must export a plain object");
  }
  const c = config as OxreactConfig;
  if (c.distribution !== undefined) validateDistribution(c.distribution);
  if (c.shell !== undefined) resolveShellConfig(c.shell);
  if (c.updater !== undefined) validateUpdater(c.updater);
  if (c.name !== undefined && (typeof c.name !== "string" || c.name.trim() === "")) {
    throw new TypeError("oxreact.config.name must be a non-empty string");
  }
  if (c.icon !== undefined && (typeof c.icon !== "string" || c.icon.trim() === "")) {
    throw new TypeError("oxreact.config.icon must be a non-empty string");
  }
  if (c.window !== undefined) {
    if (typeof c.window !== "object" || c.window === null) {
      throw new TypeError("oxreact.config.window must be an object");
    }
    if (c.window.icon !== undefined && (typeof c.window.icon !== "string" || c.window.icon.trim() === "")) {
      throw new TypeError("oxreact.config.window.icon must be a non-empty string");
    }
    if (
      c.window.width !== undefined &&
      (!Number.isFinite(c.window.width) || c.window.width <= 0)
    ) {
      throw new RangeError("oxreact.config.window.width must be a positive number");
    }
    if (
      c.window.height !== undefined &&
      (!Number.isFinite(c.window.height) || c.window.height <= 0)
    ) {
      throw new RangeError("oxreact.config.window.height must be a positive number");
    }
  }
  if (c.crashReports !== undefined && typeof c.crashReports !== "boolean") {
    throw new TypeError("oxreact.config.crashReports must be a boolean");
  }
  if (c.assets !== undefined) {
    if (!Array.isArray(c.assets)) {
      throw new TypeError("oxreact.config.assets must be an array");
    }
    for (const asset of c.assets) {
      if (typeof asset?.path !== "string" || !asset.path.startsWith("/")) {
        throw new TypeError("oxreact.config.assets[].path must start with '/'");
      }
      if (typeof asset.file !== "string" || asset.file.trim() === "") {
        throw new TypeError("oxreact.config.assets[].file must be a non-empty string");
      }
    }
  }
  const isStringArray = (value: unknown) =>
    Array.isArray(value) && value.every((entry) => typeof entry === "string");
  if (c.build?.developerHooks !== undefined && typeof c.build.developerHooks !== "boolean") {
    throw new TypeError("oxreact.config.build.developerHooks must be a boolean");
  }
  if (c.native !== undefined) {
    if (typeof c.native !== "object" || c.native === null) {
      throw new TypeError("oxreact.config.native must be an object");
    }
    for (const key of ["crate", "oxreactSource"] as const) {
      const value = c.native[key];
      if (value !== undefined && (typeof value !== "string" || value.trim() === "")) {
        throw new TypeError(`oxreact.config.native.${key} must be a non-empty string`);
      }
    }
    if (c.native.modules !== undefined && !isStringArray(c.native.modules)) {
      throw new TypeError("oxreact.config.native.modules must be an array of strings");
    }
    if (c.native.features !== undefined && !isStringArray(c.native.features)) {
      throw new TypeError("oxreact.config.native.features must be an array of strings");
    }
    if (c.native.defaultFeatures !== undefined && typeof c.native.defaultFeatures !== "boolean") {
      throw new TypeError("oxreact.config.native.defaultFeatures must be a boolean");
    }
  }
  if (c.preludes !== undefined) {
    if (!Array.isArray(c.preludes)) {
      throw new TypeError("oxreact.config.preludes must be an array");
    }
    for (const prelude of c.preludes) {
      if (typeof prelude?.file !== "string" || prelude.file.trim() === "") {
        throw new TypeError("oxreact.config.preludes[].file must be a non-empty string");
      }
      if (
        prelude.globals !== undefined &&
        (typeof prelude.globals !== "object" || prelude.globals === null || Array.isArray(prelude.globals))
      ) {
        throw new TypeError("oxreact.config.preludes[].globals must be an object");
      }
    }
  }
  if (c.network?.allow !== undefined) {
    if (
      !Array.isArray(c.network.allow) ||
      c.network.allow.some((entry) => typeof entry !== "string")
    ) {
      throw new TypeError("oxreact.config.network.allow must be an array of strings");
    }
  }
}

function sanitizeBinaryName(raw: string): string {
  const unscoped = raw.includes("/") ? raw.slice(raw.lastIndexOf("/") + 1) : raw;
  const cleaned = unscoped.replace(/[^a-zA-Z0-9._-]/g, "-").replace(/^-+|-+$/g, "");
  return cleaned || "oxreact-app";
}

function packageMetadata(dir: string): { name?: string; version?: string; author?: string | { name?: string } } {
  const filename = path.join(dir, "package.json");
  return fs.existsSync(filename) ? JSON.parse(fs.readFileSync(filename, "utf8")) : {};
}

export function findConfigFile(projectDir: string, explicitPath?: string | null): string | null {
  if (explicitPath) {
    const resolved = path.resolve(projectDir, explicitPath);
    if (!fs.existsSync(resolved)) {
      throw new Error(`Config file not found: ${resolved}`);
    }
    return resolved;
  }
  for (const file of CONFIG_FILENAMES) {
    const candidate = path.join(projectDir, file);
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return null;
}

async function loadRawConfig(configPath: string): Promise<OxreactConfig> {
  if (configPath.endsWith(".json")) {
    const parsed: unknown = JSON.parse(fs.readFileSync(configPath, "utf8"));
    validateConfig(parsed);
    return parsed;
  }
  const url = pathToFileURL(configPath);
  url.searchParams.set("t", String(fs.statSync(configPath).mtimeMs));
  const mod = (await import(url.href)) as { default?: unknown };
  const exported = mod.default ?? mod;
  const raw = typeof exported === "function" ? await exported() : exported;
  validateConfig(raw);
  return raw;
}

/**
 * Loads `oxreact.config.{ts,mjs,js,json}` from `projectDir` (or `explicitConfigPath`)
 * and merges defaults inferred from `package.json`.
 */
export async function resolveConfig(
  projectDir: string,
  options: { configPath?: string | null } = {},
): Promise<ResolvedOxreactConfig> {
  const absDir = path.resolve(projectDir);
  const configPath = findConfigFile(absDir, options.configPath);
  const raw: OxreactConfig = configPath ? await loadRawConfig(configPath) : {};

  const pkg = packageMetadata(absDir);
  const name = sanitizeBinaryName(raw.name ?? (typeof pkg.name === "string" && pkg.name.trim() || path.basename(absDir)));
  if (name === "." || name === "..") throw new TypeError("app name must name an executable file");
  const title = raw.window?.title ?? name;
  const cfg = raw.distribution ?? {};
  const suffix = name.replace(/[^a-zA-Z0-9-]/g, "-").replace(/^-+|-+$/g, "") || "app";
  const version = cfg.version ?? pkg.version ?? "1.0.0";
  const author = typeof pkg.author === "string" ? pkg.author : pkg.author?.name;
  const distribution = {
    ...(cfg.signing !== undefined && { signing: cfg.signing }),
    identifier: cfg.identifier ?? `app.oxreact.${suffix}`,
    version,
    displayName: cfg.displayName ?? title,
    publisher: cfg.publisher ?? (author?.split(/[<(]/)[0].trim() || null),
    categories: cfg.categories ?? ["Utility"],
    licenseFile: cfg.licenseFile === undefined ? null : path.resolve(configPath ? path.dirname(configPath) : absDir, cfg.licenseFile),
    macOS: { buildNumber: cfg.macOS?.buildNumber ?? (typeof version === "string" ? version.split(/[+-]/)[0] : "") },
  };
  validateDistribution({ ...distribution, publisher: distribution.publisher ?? undefined, licenseFile: distribution.licenseFile ?? undefined });
  if (distribution.licenseFile) new TextDecoder("utf-8", { fatal: true }).decode(fs.readFileSync(distribution.licenseFile));

  return {
    name,
    distribution,
    ...(raw.crashReports !== undefined && {crashReports: raw.crashReports}),
    ...(raw.shell !== undefined && {shell: resolveShellConfig(raw.shell)}),
    ...(raw.updater !== undefined && {
      updater: {
        endpoint: raw.updater.endpoint.trim(),
        ...(raw.updater.publicKeys === undefined
          ? { publicKey: raw.updater.publicKey!.trim() }
          : { publicKeys: raw.updater.publicKeys.map(key => key.trim()) }),
      },
    }),
    icon: raw.icon ?? null,
    configPath,
    window: {
      ...(raw.primaryWindowLabel !== undefined && {label: raw.primaryWindowLabel}),
      title,
      width: raw.window?.width ?? 1280,
      height: raw.window?.height ?? 800,
      resizable: raw.window?.resizable ?? true,
      icon: raw.window?.icon ?? null,
    },
    build: {
      command: raw.build?.command ?? null,
      env: { ...(raw.build?.env ?? {}) },
      distDir: raw.build?.distDir ?? null,
      entryHtml: raw.build?.entryHtml ?? "index.html",
      includeSourcemaps: raw.build?.includeSourcemaps ?? false,
      developerHooks: raw.build?.developerHooks ?? false,
      runtime: raw.build?.runtime ?? null,
      out: raw.build?.out ?? null,
    },
    network: {
      allow: [...(raw.network?.allow ?? [])],
    },
    assets: (raw.assets ?? []).map((asset) => ({ path: asset.path, file: asset.file })),
  };
}
