import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, it } from "node:test";

import {
  appPermissionAllowed,
  defaultAppDownloadPath,
  resolvePermissionOrigin,
  sanitizeAppDownloadDir,
} from "./app-session-policy";

describe("appPermissionAllowed", () => {
  it("grants fileSystem only when declared and on loopback http", () => {
    assert.equal(
      appPermissionAllowed("fileSystem", ["file-system"], {
        origin: "http://127.0.0.1:5178",
      }),
      true,
    );
    assert.equal(
      appPermissionAllowed("fileSystem", ["file-system"], {
        origin: "http://localhost:5178/canvas",
      }),
      true,
    );
    assert.equal(
      appPermissionAllowed("fileSystem", [], {
        origin: "http://127.0.0.1:5178",
      }),
      false,
    );
    assert.equal(
      appPermissionAllowed("fileSystem", ["file-system"], {
        origin: "https://example.com",
      }),
      false,
    );
    assert.equal(appPermissionAllowed("fileSystem", ["file-system"]), false);
  });

  it("maps clipboard-sanitized-write to clipboard-write", () => {
    assert.equal(
      appPermissionAllowed("clipboard-sanitized-write", ["clipboard-write"]),
      true,
    );
    assert.equal(appPermissionAllowed("clipboard-sanitized-write", []), false);
  });

  it("falls back to webContents URL when requestingOrigin/requestingUrl are empty", () => {
    assert.equal(
      resolvePermissionOrigin("", { requestingUrl: "" }, "http://127.0.0.1:5178/"),
      "http://127.0.0.1:5178/",
    );
    assert.equal(
      resolvePermissionOrigin(undefined, { requestingUrl: "", securityOrigin: "http://localhost:5178" }, ""),
      "http://localhost:5178",
    );
    assert.equal(
      resolvePermissionOrigin("http://127.0.0.1:5178", { requestingUrl: "https://evil.test" }, "https://evil.test"),
      "http://127.0.0.1:5178",
    );
  });
});

describe("download dir policy", () => {
  it("accepts only existing absolute directories and strips filename traversal", () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "litecode-app-dl-"));
    try {
      assert.equal(sanitizeAppDownloadDir(tmp), tmp);
      assert.equal(sanitizeAppDownloadDir("relative/path"), undefined);
      assert.equal(
        sanitizeAppDownloadDir(path.join(tmp, "does-not-exist")),
        undefined,
      );
      assert.equal(
        defaultAppDownloadPath(tmp, "../evil/scene.excalidraw"),
        path.join(tmp, "scene.excalidraw"),
      );
    } finally {
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
