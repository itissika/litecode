import { chmodSync, copyFileSync, existsSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const MCP_SIDECAR_NAMES = ["coding-mcp", "mind-mcp"];

function candidateNames(name, platform) {
  return platform === "win32" ? [`${name}.exe`, name] : [name, `${name}.exe`];
}

function findBinary(dirs, name, platform) {
  for (const dir of dirs) {
    for (const file of candidateNames(name, platform)) {
      const full = path.join(dir, file);
      if (existsSync(full) && statSync(full).isFile()) return full;
    }
  }
  return null;
}

/**
 * Copy built sibling MCP binaries into `dist/product` when present.
 * Missing binaries or a missing product dir are skipped cleanly so dev builds never fail.
 */
export function stageMcpSidecars(
  repoRoot,
  productDir,
  platform = process.platform,
) {
  if (!existsSync(productDir)) return [];
  const staged = [];
  for (const name of MCP_SIDECAR_NAMES) {
    if (findBinary([productDir], name, platform)) continue;
    const src = findBinary(
      [
        path.join(repoRoot, "crates", name, "target", "release"),
        path.join(repoRoot, "crates", name, "target", "debug"),
        path.join(repoRoot, "target", "release"),
        path.join(repoRoot, "target", "debug"),
      ],
      name,
      platform,
    );
    if (!src) continue;
    const dest = path.join(productDir, path.basename(src));
    copyFileSync(src, dest);
    if (platform !== "win32") chmodSync(dest, 0o755);
    staged.push({ name, from: src, to: dest });
  }
  return staged;
}

const isMain =
  Boolean(process.argv[1]) &&
  path.resolve(fileURLToPath(import.meta.url)) === path.resolve(process.argv[1]);

if (isMain) {
  const desktopRoot = path.resolve(
    path.dirname(fileURLToPath(import.meta.url)),
    "..",
  );
  const repoRoot = path.resolve(desktopRoot, "..");
  const productDir = path.join(repoRoot, "dist", "product");
  const staged = stageMcpSidecars(repoRoot, productDir);
  for (const item of staged) {
    console.log(`staged ${item.from} -> ${item.to}`);
  }
}
