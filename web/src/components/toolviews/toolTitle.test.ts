import { describe, expect, it } from "vitest";

import { toolTitle } from "./toolTitle";

describe("toolTitle", () => {
  it("defers run_code header summary to RunCodeStatus", () => {
    expect(toolTitle("run_code", { code: "return 1;" }).summary).toBe("");
  });

  it("uses generic scalar-field fallback for MCP or legacy tool calls", () => {
    expect(toolTitle("coding.exec", { offset: 0, query: "later" }).summary).toBe(
      "0",
    );
    expect(
      toolTitle("github.create_issue", { path: "/tmp", recursive: true }).summary,
    ).toBe("/tmp");
    expect(toolTitle("coding.apply_edits", { file_path: "src/a.ts" }).summary).toBe(
      "src/a.ts",
    );
  });
});
