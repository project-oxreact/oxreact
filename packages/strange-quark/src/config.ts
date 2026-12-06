// SPDX-License-Identifier: MIT
// Configuration types, defineConfig helper, and config loader for squark.config.{ts,mjs,js,json}.

import {resolveShellConfig, type ResolvedShellConfig, type SquarkShellConfig} from "./shell-config.js";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

export interface SquarkWindowConfig {
  title?: string;
  width?: number;
  height?: number;
  resizable?: boolean;
  /** Optional PNG override for the runtime window/taskbar icon (defaults to top-level `icon`). */
  icon?: string;
}

export interface SquarkBuildConfig {
  /** Shell command to run the app's own build (default: auto-detected yarn or npm run build). */
  command?: string;
  /** Extra environment variables passed to the app's build command. */
  env?: Record<string, string>;
  /** Built web output directory relative to project root (default: auto-detect dist/ then build/). */
  distDir?: string;
  /** Entry HTML file relative to distDir (default: index.html). */
  entryHtml?: string;
  /** Include .map sourcemap files in the .sqpak archive (default: false). */
  includeSourcemaps?: boolean;
  /** Enable developer and test hooks in the built application (default: false). */
  developerHooks?: boolean;
  /** Path to the prebuilt squark-runtime binary. */
  runtime?: string;
  /** Output binary path relative to project root (default: dist/<name>). */
  out?: string;
}

export interface SquarkAssetConfig {
  /** Absolute pack path the app requests, e.g. "/assets/Font-Bold.woff2". */
  path: string;
  /** File to read the bytes from, relative to the config file's directory. */
  file: string;
}

export interface SquarkNetworkConfig {
  /** Allowed external origins or host patterns for runtime fetch/WebSocket. */
  allow?: string[];
}

export interface SquarkNativeConfig {
  /**
   * The app's native module crate: a Rust library whose `modules()` returns
   * `Vec<squark_native::Module>`. `squark build` links it into an app runtime.
   */
  crate?: string;
  /** Native modules the app may call; calls to any other module fail. */
  modules?: string[];
  /** Strange Quark source checkout to build the app runtime from (default: SQUARK_SOURCE_DIR). */
  squarkSource?: string;
  /** Cargo features of the native crate to enable. */
  features?: string[];
  /** Whether the native crate's default features stay on (default: true). */
  defaultFeatures?: boolean;
}

export interface SquarkPrelude {
  /**
   * A classic script run before the app's own scripts: a path relative to the
   * project (`./`, `../`, absolute), or a path inside an installed package
   * (`@scope/pkg/dist/file.js`).
   */
  file: string;
  /** Globals assigned before the script runs, as `globalThis[name] = value`. */
  globals?: Record<string, unknown>;
}

export interface SquarkConfig {
  shell?: SquarkShellConfig;
  primaryWindowLabel?: string;
  name?: string;
  /** App icon file relative to the config file (PNG recommended; `.icns` and `.ico` pass through). */
  icon?: string;
  /** Extra files packed at exact paths the app build did not emit. */
  assets?: SquarkAssetConfig[];
  window?: SquarkWindowConfig;
  build?: SquarkBuildConfig;
  network?: SquarkNetworkConfig;
  native?: SquarkNativeConfig;
  /** Scripts run before the app's, in order; optional packages provide them. */
  preludes?: SquarkPrelude[];
}

export interface ResolvedSquarkConfig {
  shell?: ResolvedShellConfig;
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
  assets: SquarkAssetConfig[];
}

const CONFIG_FILENAMES = [
  "squark.config.ts",
  "squark.config.mjs",
  "squark.config.js",
  "squark.config.json",
] as const;

/**
 * Identity helper providing strict TypeScript autocompletion and runtime validation
 * for `squark.config.ts` files.
 */
export function defineConfig(config: SquarkConfig): SquarkConfig {
  validateConfig(config);
  return config;
}

export function validateConfig(config: unknown): asserts config is SquarkConfig {
  if (typeof config !== "object" || config === null || Array.isArray(config)) {
    throw new TypeError("squark.config must export a plain object");
  }
  const c = config as SquarkConfig;
  if (c.shell !== undefined) resolveShellConfig(c.shell);
  if (c.name !== undefined && (typeof c.name !== "string" || c.name.trim() === "")) {
    throw new TypeError("squark.config.name must be a non-empty string");
  }
  if (c.icon !== undefined && (typeof c.icon !== "string" || c.icon.trim() === "")) {
    throw new TypeError("squark.config.icon must be a non-empty string");
  }
  if (c.window !== undefined) {
    if (typeof c.window !== "object" || c.window === null) {
      throw new TypeError("squark.config.window must be an object");
    }
    if (c.window.icon !== undefined && (typeof c.window.icon !== "string" || c.window.icon.trim() === "")) {
      throw new TypeError("squark.config.window.icon must be a non-empty string");
    }
    if (
      c.window.width !== undefined &&
      (!Number.isFinite(c.window.width) || c.window.width <= 0)
    ) {
      throw new RangeError("squark.config.window.width must be a positive number");
    }
    if (
      c.window.height !== undefined &&
      (!Number.isFinite(c.window.height) || c.window.height <= 0)
    ) {
      throw new RangeError("squark.config.window.height must be a positive number");
    }
  }
  if (c.assets !== undefined) {
    if (!Array.isArray(c.assets)) {
      throw new TypeError("squark.config.assets must be an array");
    }
    for (const asset of c.assets) {
      if (typeof asset?.path !== "string" || !asset.path.startsWith("/")) {
        throw new TypeError("squark.config.assets[].path must start with '/'");
      }
      if (typeof asset.file !== "string" || asset.file.trim() === "") {
        throw new TypeError("squark.config.assets[].file must be a non-empty string");
      }
    }
  }
  const isStringArray = (value: unknown) =>
    Array.isArray(value) && value.every((entry) => typeof entry === "string");
  if (c.build?.developerHooks !== undefined && typeof c.build.developerHooks !== "boolean") {
    throw new TypeError("squark.config.build.developerHooks must be a boolean");
  }
  if (c.native !== undefined) {
    if (typeof c.native !== "object" || c.native === null) {
      throw new TypeError("squark.config.native must be an object");
    }
    for (const key of ["crate", "squarkSource"] as const) {
      const value = c.native[key];
      if (value !== undefined && (typeof value !== "string" || value.trim() === "")) {
        throw new TypeError(`squark.config.native.${key} must be a non-empty string`);
      }
    }
    if (c.native.modules !== undefined && !isStringArray(c.native.modules)) {
      throw new TypeError("squark.config.native.modules must be an array of strings");
    }
    if (c.native.features !== undefined && !isStringArray(c.native.features)) {
      throw new TypeError("squark.config.native.features must be an array of strings");
    }
    if (c.native.defaultFeatures !== undefined && typeof c.native.defaultFeatures !== "boolean") {
      throw new TypeError("squark.config.native.defaultFeatures must be a boolean");
    }
  }
  if (c.preludes !== undefined) {
    if (!Array.isArray(c.preludes)) {
      throw new TypeError("squark.config.preludes must be an array");
    }
    for (const prelude of c.preludes) {
      if (typeof prelude?.file !== "string" || prelude.file.trim() === "") {
        throw new TypeError("squark.config.preludes[].file must be a non-empty string");
      }
      if (
        prelude.globals !== undefined &&
        (typeof prelude.globals !== "object" || prelude.globals === null || Array.isArray(prelude.globals))
      ) {
        throw new TypeError("squark.config.preludes[].globals must be an object");
      }
    }
  }
  if (c.network?.allow !== undefined) {
    if (
      !Array.isArray(c.network.allow) ||
      c.network.allow.some((entry) => typeof entry !== "string")
    ) {
      throw new TypeError("squark.config.network.allow must be an array of strings");
    }
  }
}

function sanitizeBinaryName(raw: string): string {
  const unscoped = raw.includes("/") ? raw.slice(raw.lastIndexOf("/") + 1) : raw;
  const cleaned = unscoped.replace(/[^a-zA-Z0-9._-]/g, "-").replace(/^-+|-+$/g, "");
  return cleaned || "squark-app";
}

function inferProjectName(projectDir: string): string {
  const pkgPath = path.join(projectDir, "package.json");
  if (fs.existsSync(pkgPath)) {
    try {
      const pkg = JSON.parse(fs.readFileSync(pkgPath, "utf8")) as { name?: unknown };
      if (typeof pkg.name === "string" && pkg.name.trim() !== "") {
        return sanitizeBinaryName(pkg.name.trim());
      }
    } catch {
      // Fall back to directory name.
    }
  }
  return sanitizeBinaryName(path.basename(projectDir));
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

async function loadRawConfig(configPath: string): Promise<SquarkConfig> {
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
 * Loads `squark.config.{ts,mjs,js,json}` from `projectDir` (or `explicitConfigPath`)
 * and merges defaults inferred from `package.json`.
 */
export async function resolveConfig(
  projectDir: string,
  options: { configPath?: string | null } = {},
): Promise<ResolvedSquarkConfig> {
  const absDir = path.resolve(projectDir);
  const configPath = findConfigFile(absDir, options.configPath);
  const raw: SquarkConfig = configPath ? await loadRawConfig(configPath) : {};

  const name = raw.name ? sanitizeBinaryName(raw.name) : inferProjectName(absDir);
  const title = raw.window?.title ?? name;

  return {
    name,
    ...(raw.shell !== undefined && {shell: resolveShellConfig(raw.shell)}),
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
