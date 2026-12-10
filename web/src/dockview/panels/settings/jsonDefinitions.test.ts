import { describe, expect, it } from "vitest";

import { parseMcpJson } from "./jsonDefinitions";

describe("parseMcpJson", () => {
  it("accepts a stdio server", () => {
    const result = parseMcpJson(`{
      "id": "filesystem",
      "command": "npx",
      "args": ["-y", "server"],
      "transport": { "type": "stdio" }
    }`);
    expect(result).toMatchObject({
      ok: { id: "filesystem", def: { command: "npx", timeout: 60 } },
    });
  });

  it("keeps a declared timeout", () => {
    const result = parseMcpJson(`{
      "id": "filesystem",
      "command": "npx",
      "timeout": 300,
      "transport": { "type": "stdio" }
    }`);
    expect(result).toMatchObject({
      ok: { def: { timeout: 300 } },
    });
  });

  it("rejects missing stdio command", () => {
    expect(
      parseMcpJson(`{"id":"x","command":"","transport":{"type":"stdio"}}`),
    ).toEqual({
      skip: "invalid",
    });
  });
});
