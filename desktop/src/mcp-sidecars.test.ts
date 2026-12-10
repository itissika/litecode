import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, it } from "node:test";
import { pathToFileURL } from "node:url";

import {
  prependPathDirs,
  resolveMcpSidecarBinaries,
  resolveMcpSidecarBinary,
} from "./bundle-paths";

type StageMod = {
  stageMcpSidecars: (
    repoRoot: string,
    productDir: string,
    platform?: NodeJS.Platform,
  ) => Array<{ name: string; from: string; to: string }>;
};

const importEsm = new Function("url", "return import(url)") as (
  url: string,
) => Promise<StageMod>;

const temps: string[] = [];

afterEach(() => {
  for (const dir of temps.splice(0)) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function tmp(prefix: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  temps.push(dir);
  return dir;
}

function touch(file: string, content = "bin"): string {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
  return file;
}

describe("MCP sidecar binary resolution", () => {
  it("prefers sibling binaries in sidecarRoot over dev crate targets", () => {
    const sidecar = tmp("lc-sidecar-");
    const repo = tmp("lc-repo-");
    const bundledCoding = touch(path.join(sidecar, "coding-mcp.exe"));
    touch(path.join(repo, "crates", "coding-mcp", "target", "release", "coding-mcp.exe"));
    const devMind = touch(path.join(repo, "crates", "mind-mcp", "target", "debug", "mind-mcp.exe"));

    assert.equal(
      resolveMcpSidecarBinary("coding-mcp", { sidecarRoot: sidecar, repoRoot: repo, platform: "win32" }),
      bundledCoding,
    );
    assert.deepEqual(
      resolveMcpSidecarBinaries({ sidecarRoot: sidecar, repoRoot: repo, platform: "win32" }),
      { "coding-mcp": bundledCoding, "mind-mcp": devMind },
    );
  });

  it("never falls back into a repo tree when packaged (repoRoot undefined)", () => {
    const sidecar = tmp("lc-packaged-");
    assert.equal(
      resolveMcpSidecarBinary("coding-mcp", { sidecarRoot: sidecar, platform: "win32" }),
      null,
    );
    assert.deepEqual(
      resolveMcpSidecarBinaries({ sidecarRoot: sidecar, platform: "win32" }),
      {},
    );
  });

  it("prepends unique PATH directories without duplicating existing ones", () => {
    assert.equal(
      prependPathDirs("C:\\Windows;C:\\Tools", ["C:\\Sidecar", "c:\\tools", "C:\\Sidecar"], ";"),
      "C:\\Sidecar;c:\\tools;C:\\Windows",
    );
  });
});

describe("stage-mcp-sidecars script", () => {
  it("copies available sibling binaries into dist/product and skips missing ones", async () => {
    const script = path.resolve(__dirname, "../scripts/stage-mcp-sidecars.mjs");
    const mod = await importEsm(pathToFileURL(script).href);

    const repo = tmp("lc-stage-");
    const product = path.join(repo, "dist", "product");
    fs.mkdirSync(product, { recursive: true });
    const codingSrc = touch(
      path.join(repo, "crates", "coding-mcp", "target", "release", "coding-mcp.exe"),
      "coding",
    );

    const staged = mod.stageMcpSidecars(repo, product, "win32");
    assert.equal(staged.length, 1);
    assert.equal(staged[0].name, "coding-mcp");
    assert.equal(staged[0].from, codingSrc);
    assert.equal(fs.readFileSync(path.join(product, "coding-mcp.exe"), "utf8"), "coding");

    // Re-running is idempotent and never overwrites an existing sibling binary.
    assert.deepEqual(mod.stageMcpSidecars(repo, product, "win32"), []);
  });

  it("is a no-op when productDir does not exist", async () => {
    const script = path.resolve(__dirname, "../scripts/stage-mcp-sidecars.mjs");
    const mod = await importEsm(pathToFileURL(script).href);
    const repo = tmp("lc-stage-missing-");
    assert.deepEqual(
      mod.stageMcpSidecars(repo, path.join(repo, "dist", "product"), "win32"),
      [],
    );
  });
});
