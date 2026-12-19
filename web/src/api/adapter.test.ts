import { describe, expect, it } from "vitest";

import {
  isAssistantMessage,
  isHiddenHumanRow,
  isHumanUserRow,
  isHumanViewKind,
  isTranscriptMarkRow,
  isWellFormedBufferRow,
  latestAssistantText,
  mergeCommittedItem,
  optimisticUserSealText,
  sealMismatchError,
  transcriptMarkKind,
  userTextItem,
} from "./adapter";
import type { HumanRow, Item } from "./types";

const userRow = (seq: number, text: string): HumanRow => ({
  seq,
  kind: "item/user",
  state: "final",
  body: userTextItem(text),
});

const assistantRow = (
  seq: number,
  text: string,
  status = "completed",
): HumanRow => ({
  seq,
  kind: "item/assistant",
  state: "final",
  body: {
    type: "message",
    role: "assistant",
    id: `a${seq}`,
    status,
    content: [{ type: "output_text", text, annotations: [] }],
  },
});

const reasoningRow = (seq: number, text: string): HumanRow => ({
  seq,
  kind: "item/assistant",
  state: "final",
  body: {
    type: "reasoning",
    id: `r${seq}`,
    summary: [{ type: "summary_text", text }],
  },
});

describe("kind-based HumanView rows", () => {
  it("counts only explicit item/user rows; job-exit is not a user anchor", () => {
    const rows: HumanRow[] = [
      userRow(0, "u0"),
      {
        seq: 1,
        kind: "compacted",
        state: "final",
        body: { summary: "hidden", from: 0, to: 1 },
      },
      {
        seq: 2,
        kind: "reminder/bash_exit",
        state: "final",
        body: {
          kind: "bash_exit",
          exits: [],
          running: [],
          text: "not inspected",
        },
      },
      userRow(3, "u1"),
    ];
    expect(isHiddenHumanRow(rows[2]!)).toBe(false);
    expect(isHumanUserRow(rows[2]!)).toBe(false);
    expect(isTranscriptMarkRow(rows[1]!)).toBe(true);
    expect(isTranscriptMarkRow(rows[2]!)).toBe(true);
    expect(isHumanUserRow(rows[0]!)).toBe(true);
  });

  it("does not infer log kind from body", () => {
    expect(isHumanViewKind("future/widget")).toBe(false);
    expect(
      isWellFormedBufferRow({
        seq: 1,
        item: userTextItem("legacy"),
      }),
    ).toBe(false);
    expect(
      isWellFormedBufferRow({
        seq: 1,
        kind: "item/user",
        state: "final",
        body: userTextItem("ok"),
      }),
    ).toBe(true);
  });

  it("shows subagent completion reminders as one-line marks, not hidden rows", () => {
    const subagent: HumanRow = {
      seq: 1,
      kind: "reminder/subagent_settled",
      state: "final",
      body: {
        kind: "subagent_settled",
        settled: [
          {
            child_session_id: "child-abc",
            turn_id: "t1",
            agent: "reviewer",
            reason: "completed",
          },
        ],
        text: "source: subagent",
      },
    };
    const other: HumanRow = {
      seq: 2,
      kind: "reminder/bash_exit",
      state: "final",
      body: {
        kind: "bash_exit",
        exits: [
          {
            job_id: "bg_1",
            command: "echo",
            exit_code: 0,
            killed: false,
            output_file: "out",
          },
        ],
        running: [],
        text: "Background bash bg_1 exited",
      },
    };
    expect(isHiddenHumanRow(subagent)).toBe(false);
    expect(isTranscriptMarkRow(subagent)).toBe(true);
    expect(transcriptMarkKind(subagent)).toBe("subagent_exit");
    expect(isHiddenHumanRow(other)).toBe(false);
    expect(isTranscriptMarkRow(other)).toBe(true);
    expect(transcriptMarkKind(other)).toBe("job_exit");
  });

  it("hides a reminder when the row says so, without a second kind list", () => {
    const hidden: HumanRow = {
      seq: 8,
      kind: "reminder/env",
      state: "final",
      hidden: true,
      body: { kind: "env", text: "cwd" },
    } as unknown as HumanRow;
    expect(isHiddenHumanRow(hidden)).toBe(true);
    expect(isHumanViewKind("reminder/env")).toBe(false);
    const mentions = { ...hidden, kind: "reminder/mentions" } as unknown as HumanRow;
    expect(isHiddenHumanRow(mentions)).toBe(true);
    expect(isHumanViewKind("reminder/mentions")).toBe(false);
    expect(isTranscriptMarkRow(mentions)).toBe(false);
    expect(transcriptMarkKind(mentions)).toBeNull();
  });

  it("hides a plan-review reminder; plan execution stays its own mark", () => {
    const plan: HumanRow = {
      seq: 3,
      kind: "reminder/plan_changed",
      state: "final",
      hidden: true,
      body: {
        kind: "plan_changed",
        relative_path: ".litecode/plan/calm.md",
        revision: "abc",
        text: "[Plan updated] .litecode/plan/calm.md",
      },
    };
    expect(isHiddenHumanRow(plan)).toBe(true);
    expect(isHumanViewKind(plan.kind)).toBe(false);
    expect(isTranscriptMarkRow(plan)).toBe(false);
    expect(transcriptMarkKind(plan)).toBeNull();
  });

  it("shows the plan-execution trigger as its own mark, not a user bubble", () => {
    const exec: HumanRow = {
      seq: 4,
      kind: "plan/execute",
      state: "final",
      body: userTextItem("按当前计划开始执行。"),
    };
    expect(isHiddenHumanRow(exec)).toBe(false);
    expect(isHumanViewKind(exec.kind)).toBe(true);
    expect(isHumanUserRow(exec)).toBe(false);
    expect(isTranscriptMarkRow(exec)).toBe(true);
    expect(transcriptMarkKind(exec)).toBe("plan_execute");
    // It seals the optimistic composer bubble it replaced.
    expect(optimisticUserSealText(exec)).toBe("按当前计划开始执行。");
  });

  it("seals optimistic composer bubbles only for user and plan-execute rows", () => {
    expect(optimisticUserSealText(userRow(1, "hi"))).toBe("hi");
    expect(
      optimisticUserSealText({
        seq: 2,
        kind: "reminder/plan_changed",
        state: "final",
        body: {
          kind: "plan_changed",
          relative_path: ".litecode/plan/calm.md",
          revision: "",
          text: "hi",
        },
      }),
    ).toBeNull();
  });

  it("classifies visible ctx/event and ctx/state as context_mark and hides invisible ones", () => {
    const visibleEvent: HumanRow = {
      seq: 10,
      kind: "ctx/event",
      state: "final",
      body: {
        source: "subagent",
        event_id: "subagent:settled:c1:t1",
        text: "subagent settled",
        visible: true,
        display: {
          summary: "subagent settled · reviewer · completed",
          target_session_id: "c1",
        },
      },
    };
    expect(isHumanViewKind(visibleEvent.kind)).toBe(true);
    expect(isHiddenHumanRow(visibleEvent)).toBe(false);
    expect(isTranscriptMarkRow(visibleEvent)).toBe(true);
    expect(transcriptMarkKind(visibleEvent)).toBe("context_mark");

    const hiddenState: HumanRow = {
      seq: 11,
      kind: "ctx/state",
      state: "final",
      hidden: true,
      body: {
        entries: [{ key: "env", version: "v1" }],
        text: "Environment: cwd /tmp",
        visible: false,
      },
    };
    expect(isHumanViewKind(hiddenState.kind)).toBe(true);
    expect(isHiddenHumanRow(hiddenState)).toBe(true);
    expect(isTranscriptMarkRow(hiddenState)).toBe(false);
    expect(transcriptMarkKind(hiddenState)).toBeNull();
  });

});

describe("latestAssistantText", () => {
  it("returns the last non-empty assistant text in seq order", () => {
    const rows: HumanRow[] = [
      assistantRow(0, "first probe"),
      assistantRow(1, "checking the tests"),
      assistantRow(2, "wrapping up"),
    ];
    expect(latestAssistantText(rows)).toBe("wrapping up");
  });

  it("skips reasoning items, user rows, and streaming empty shells", () => {
    const rows: HumanRow[] = [
      userRow(0, "user prompt"),
      reasoningRow(1, "thinking…"),
      assistantRow(2, "", "in_progress"),
      assistantRow(3, "done"),
    ];
    expect(latestAssistantText(rows)).toBe("done");
  });

  it("returns an empty string when there is no non-empty assistant text", () => {
    expect(
      latestAssistantText([userRow(0, "hi"), reasoningRow(1, "hmm")]),
    ).toBe("");
    expect(latestAssistantText([])).toBe("");
  });

  it("only considers trailing text when later assistant messages are empty", () => {
    const rows: HumanRow[] = [
      assistantRow(0, "earlier"),
      assistantRow(1, "", "in_progress"),
    ];
    expect(latestAssistantText(rows)).toBe("earlier");
  });
});

describe("sealMismatchError", () => {
  it("flags type contradiction", () => {
    const live: Item = {
      type: "message",
      role: "assistant",
      id: "msg_1",
      status: "in_progress",
      content: [{ type: "output_text", text: "a", annotations: [] }],
    };
    const committed: Item = {
      type: "reasoning",
      id: "msg_1",
      summary: [],
    };
    expect(sealMismatchError(live, committed)).toMatch(/type=/);
  });

  it("allows same-type seal", () => {
    const live: Item = emptyMsg("msg_1", "partial");
    const committed: Item = emptyMsg("msg_1", "final");
    expect(sealMismatchError(live, committed)).toBeNull();
  });
});

describe("mergeCommittedItem", () => {
  it("stamps status when visible text already matches", () => {
    const content = [
      { type: "output_text" as const, text: "hello", annotations: [] },
    ];
    const liveItem: Item = {
      type: "message",
      role: "assistant",
      id: "msg_1",
      status: "in_progress",
      content,
    };
    const merged = mergeCommittedItem(liveItem, {
      type: "message",
      role: "assistant",
      id: "msg_1",
      status: "completed",
      content: [{ type: "output_text", text: "hello", annotations: [] }],
    });
    expect(merged).toMatchObject({ id: "msg_1", status: "completed" });
    expect(isAssistantMessage(merged) && merged.content).toBe(content);
  });

  it("replaces the item when visible content diverges", () => {
    const liveItem = emptyMsg("msg_1", "partial");
    const committed = emptyMsg("msg_1", "final");
    expect(mergeCommittedItem(liveItem, committed)).toBe(committed);
  });
});

function emptyMsg(id: string, text: string): Item {
  return {
    type: "message",
    role: "assistant",
    id,
    status: "completed",
    content: [{ type: "output_text", text, annotations: [] }],
  };
}
