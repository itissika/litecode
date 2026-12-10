import { describe, expect, it } from "vitest";

import { processToolBucket } from "./toolCategory";

describe("processToolBucket", () => {
  it("maps exec and edit tools (bare or dotted MCP) to dedicated buckets", () => {
    expect(processToolBucket("exec_command")).toBe("bash");
    expect(processToolBucket("coding.exec")).toBe("bash");
    expect(processToolBucket("edit")).toBe("edit");
    expect(processToolBucket("coding.apply_edits")).toBe("edit");
  });

  it("excludes subagent rows from header counts", () => {
    expect(processToolBucket("subagent_wait")).toBeNull();
    expect(processToolBucket("subagent_stop")).toBeNull();
    expect(processToolBucket("subagent_launch")).toBeNull();
    expect(processToolBucket("subagent_list")).toBeNull();
    expect(processToolBucket("subagent.launch")).toBeNull();
    expect(processToolBucket("subagent.wait")).toBeNull();
  });

  it("excludes the session-mount capsules (todo / plan) from header counts", () => {
    expect(processToolBucket("todo")).toBeNull();
    expect(processToolBucket("plan")).toBeNull();
    expect(processToolBucket("mind.todo_write")).toBeNull();
    expect(processToolBucket("mind.plan_create")).toBeNull();
    expect(processToolBucket("mind.plan_finish")).toBeNull();
  });

  it("groups remaining tools under tool", () => {
    expect(processToolBucket("run_code")).toBe("tool");
    expect(processToolBucket("read")).toBe("tool");
    expect(processToolBucket("coding.read")).toBe("tool");
    expect(processToolBucket("grep")).toBe("tool");
    expect(processToolBucket("github.create_issue")).toBe("tool");
  });
});
