import { spawnSync } from "node:child_process";
import path from "node:path";

// Normalize Windows drive letter to uppercase so Vite/Vitest ESM URLs match.
const rawCwd = process.cwd();
const cwd =
  process.platform === "win32" && /^[a-z]:/.test(rawCwd)
    ? rawCwd[0].toUpperCase() + rawCwd.slice(1)
    : rawCwd;

const vitestBin = path.join(cwd, "node_modules", "vitest", "vitest.mjs");
const res = spawnSync(process.execPath, [vitestBin, ...process.argv.slice(2)], {
  cwd,
  stdio: "inherit",
});
process.exit(res.status ?? 1);
