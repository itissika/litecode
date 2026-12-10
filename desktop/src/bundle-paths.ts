import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

export const LINUX_TAR_NAME = "litecode-server-linux-x64.tar.gz";
export const BUNDLED_MODEL_REL = "ibm-granite/granite-embedding-97m-multilingual-r2";
/** Written beside the extracted server; SHA-256 of the local embed tree (not app version). */
export const MODEL_STAMP_FILE = ".model.sha256";
export const MCP_SIDECAR_BINARIES = ["coding-mcp", "mind-mcp"] as const;
export type McpSidecarName = (typeof MCP_SIDECAR_BINARIES)[number];

const HF_TOKENIZER = "tokenizer.json";
const HF_CONFIG = "config.json";
const ONNX_Q8Q4 = path.join("artifacts", "ort-lin-q8-emb-q4-bs128-a1.onnx");

export function litecodeBundlesDir(): string {
  if (process.platform === "win32") {
    const local = process.env.LOCALAPPDATA || path.join(os.homedir(), "AppData", "Local");
    return path.join(local, "litecode", "bundles");
  }
  const home = process.env.XDG_DATA_HOME || path.join(os.homedir(), ".local", "share");
  return path.join(home, "litecode", "bundles");
}

export function isModelDirReady(dir: string): boolean {
  return (
    fs.existsSync(path.join(dir, HF_TOKENIZER)) &&
    fs.existsSync(path.join(dir, HF_CONFIG)) &&
    fs.existsSync(path.join(dir, ONNX_Q8Q4))
  );
}

const MODEL_HASH_RELS = [
  HF_TOKENIZER,
  HF_CONFIG,
  path.join("1_Pooling", "config.json"),
  ONNX_Q8Q4,
  `${ONNX_Q8Q4}.data`,
];

/** Stable fingerprint of a ready HF embed directory for remote skip-if-match. */
export function hashModelDir(dir: string): string {
  const hash = createHash("sha256");
  for (const rel of MODEL_HASH_RELS) {
    const file = path.join(dir, rel);
    if (!fs.existsSync(file) || !fs.statSync(file).isFile()) continue;
    hash.update(rel.replaceAll("\\", "/"));
    hash.update(fs.readFileSync(file));
  }
  return hash.digest("hex");
}

/** Accept HF dir, models/ root, or bundle root. */
export function resolveHfModelDir(root: string): string | null {
  if (isModelDirReady(root)) return root;
  const nested = path.join(root, BUNDLED_MODEL_REL);
  if (isModelDirReady(nested)) return nested;
  const underModels = path.join(root, "models", BUNDLED_MODEL_REL);
  if (isModelDirReady(underModels)) return underModels;
  return null;
}

/**
 * Repo checkout root for dev-only fallbacks (`<repo>/models`, `<repo>/dist/linux`).
 * A packaged app never resolves into a source tree: `undefined` when packaged.
 * `desktopDir` is the desktop package dir (`app.getAppPath()` in dev).
 */
export function devRepoRoot(isPackaged: boolean, desktopDir: string): string | undefined {
  return isPackaged ? undefined : path.resolve(desktopDir, "..");
}

/** Dev-only `<repo>/dist/linux/<tar>`; `undefined` in a packaged app. */
export function devLinuxBundleTar(isPackaged: boolean, desktopDir: string): string | undefined {
  const repo = devRepoRoot(isPackaged, desktopDir);
  return repo ? path.join(repo, "dist", "linux", LINUX_TAR_NAME) : undefined;
}

/**
 * Bundled-asset lookup order: the copied dist file (`distRel`) first, then
 * dev-tree probes (`webRels`, also relative to `desktopDistDir`). Paths derive
 * from `desktopDistDir` only — cwd must never decide what loads.
 */
export function webAssetCandidates(
  desktopDistDir: string,
  distRel: string | null,
  webRels: string[],
): string[] {
  const candidates: string[] = [];
  if (distRel) candidates.push(path.join(desktopDistDir, distRel));
  for (const rel of webRels) candidates.push(path.join(desktopDistDir, rel));
  return candidates;
}

/** Contents of the first readable candidate, else null. */
export function readBundledAsset(candidates: string[]): Buffer | null {
  for (const candidate of candidates) {
    try {
      return fs.readFileSync(candidate);
    } catch {
      // try next candidate
    }
  }
  return null;
}

export function resolveBundledModelDir(opts: {
  sidecarRoot?: string;
  repoRoot?: string;
}): string | null {
  const envDir = process.env.LITECODE_MODEL_DIR?.trim();
  if (envDir) {
    const resolved = resolveHfModelDir(envDir);
    if (resolved) return resolved;
  }
  const bundleRoot = process.env.LITECODE_BUNDLE_ROOT?.trim();
  if (bundleRoot) {
    const resolved = resolveHfModelDir(bundleRoot);
    if (resolved) return resolved;
  }
  const fromDefault = resolveHfModelDir(litecodeBundlesDir());
  if (fromDefault) return fromDefault;
  if (opts.sidecarRoot) {
    const resolved = resolveHfModelDir(opts.sidecarRoot);
    if (resolved) return resolved;
  }
  if (opts.repoRoot) {
    const resolved = resolveHfModelDir(opts.repoRoot);
    if (resolved) return resolved;
  }
  return null;
}

export type LinuxBundleFiles = { tar: string; checksum: string };

function completeLinuxBundle(tar: string): LinuxBundleFiles | null {
  const checksum = `${tar}.sha256`;
  if (fs.existsSync(tar) && fs.existsSync(checksum)) {
    return { tar, checksum };
  }
  return null;
}

export function linuxBundleCandidateTars(opts: {
  packagedTar?: string;
  developmentTar?: string;
}): string[] {
  const candidates: string[] = [];
  if (opts.packagedTar) candidates.push(opts.packagedTar);
  const envTar = process.env.LITECODE_LINUX_BUNDLE?.trim();
  if (envTar) candidates.push(envTar);
  const bundleRoot = process.env.LITECODE_BUNDLE_ROOT?.trim();
  if (bundleRoot) candidates.push(path.join(bundleRoot, "linux", LINUX_TAR_NAME));
  candidates.push(path.join(litecodeBundlesDir(), "linux", LINUX_TAR_NAME));
  if (opts.developmentTar) candidates.push(opts.developmentTar);
  return candidates;
}

function missingLinuxBundleMessage(candidates: string[]): string {
  const listed = candidates.map((p) => `  ${p}`).join("\n");
  return [
    "Linux server bundle (tar + .sha256) was not found.",
    "Place litecode-server-linux-x64.tar.gz and its .sha256 next to each other, then retry Open Remote.",
    "Search order:",
    listed,
    "Overrides: LITECODE_LINUX_BUNDLE (tar file) or LITECODE_BUNDLE_ROOT/linux/",
    `Default: ${path.join(litecodeBundlesDir(), "linux", LINUX_TAR_NAME)}`,
  ].join("\n");
}

export function resolveLinuxBundle(opts: {
  packagedTar?: string;
  developmentTar?: string;
}): LinuxBundleFiles {
  const candidates = linuxBundleCandidateTars(opts);
  for (const tar of candidates) {
    const found = completeLinuxBundle(tar);
    if (found) return found;
  }
  throw new Error(missingLinuxBundleMessage(candidates));
}

function binaryNames(baseName: string, platform: NodeJS.Platform): string[] {
  return platform === "win32"
    ? [`${baseName}.exe`, baseName]
    : [baseName, `${baseName}.exe`];
}

function findNamedBinaryIn(
  dir: string,
  baseName: string,
  platform: NodeJS.Platform,
): string | null {
  for (const file of binaryNames(baseName, platform)) {
    const candidate = path.join(dir, file);
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      return candidate;
    }
  }
  return null;
}

/** Resolve an optional sibling MCP binary (sidecar dir first; dev repo fallbacks only when unpackaged). */
export function resolveMcpSidecarBinary(
  name: McpSidecarName,
  opts: { sidecarRoot?: string; repoRoot?: string; platform?: NodeJS.Platform },
): string | null {
  const platform = opts.platform ?? process.platform;
  const dirs: string[] = [];
  if (opts.sidecarRoot) dirs.push(opts.sidecarRoot);
  if (opts.repoRoot) {
    dirs.push(
      path.join(opts.repoRoot, "dist", "product"),
      path.join(opts.repoRoot, "crates", name, "target", "release"),
      path.join(opts.repoRoot, "crates", name, "target", "debug"),
      path.join(opts.repoRoot, "target", "release"),
      path.join(opts.repoRoot, "target", "debug"),
    );
  }
  for (const dir of dirs) {
    const found = findNamedBinaryIn(dir, name, platform);
    if (found) return found;
  }
  return null;
}

/** Resolve all available bundled/dev MCP sidecar binaries (`coding-mcp`, `mind-mcp`). */
export function resolveMcpSidecarBinaries(opts: {
  sidecarRoot?: string;
  repoRoot?: string;
  platform?: NodeJS.Platform;
}): Partial<Record<McpSidecarName, string>> {
  const found: Partial<Record<McpSidecarName, string>> = {};
  for (const name of MCP_SIDECAR_BINARIES) {
    const bin = resolveMcpSidecarBinary(name, opts);
    if (bin) found[name] = bin;
  }
  return found;
}

/** Prepend unique directories onto a PATH string without duplicating entries. */
export function prependPathDirs(
  currentPath: string | undefined,
  dirs: readonly string[],
  delimiter = path.delimiter,
): string {
  const existing = (currentPath ?? "").split(delimiter).filter(Boolean);
  const norm = (value: string) =>
    delimiter === ";" ? value.toLowerCase() : value;
  const seen = new Set<string>();
  const out: string[] = [];
  for (const entry of [...dirs, ...existing]) {
    if (!entry) continue;
    const key = norm(entry);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(entry);
  }
  return out.join(delimiter);
}
