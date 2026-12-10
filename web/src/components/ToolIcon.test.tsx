import { cleanup, render } from "@testing-library/react";
import {
  BracketsCurlyIcon,
  BrainIcon,
  FileTextIcon,
  ListChecksIcon,
  MagnifyingGlassIcon,
  PencilIcon,
  PlugsConnectedIcon,
  QuestionMarkIcon,
  RobotIcon,
  StrategyIcon,
  TerminalIcon,
  WrenchIcon,
} from "@phosphor-icons/react";
import { afterEach, describe, expect, it } from "vitest";

import { ToolIcon, glyphFor } from "./ToolIcon";

afterEach(() => {
  cleanup();
});

describe("tool glyph mapping", () => {
  it("recognizes dotted coding-mcp and mind-mcp tool names", () => {
    expect(glyphFor("coding.read")).toBe(FileTextIcon);
    expect(glyphFor("coding.apply_edits")).toBe(PencilIcon);
    expect(glyphFor("coding.exec")).toBe(TerminalIcon);
    expect(glyphFor("coding.go_to_definition")).toBe(BracketsCurlyIcon);
    expect(glyphFor("mind.todo_write")).toBe(ListChecksIcon);
    expect(glyphFor("mind.plan_create")).toBe(StrategyIcon);
    expect(glyphFor("mind.memory_upsert")).toBe(BrainIcon);
    expect(glyphFor("mind.ask_user")).toBe(QuestionMarkIcon);
    expect(glyphFor("mind.session_search")).toBe(MagnifyingGlassIcon);
    expect(glyphFor("bot.create")).toBe(RobotIcon);
  });

  it("covers bare search and legacy tool names", () => {
    expect(glyphFor("grep")).toBe(MagnifyingGlassIcon);
    expect(glyphFor("session_search")).toBe(MagnifyingGlassIcon);
    expect(glyphFor("ask_user")).toBe(QuestionMarkIcon);
  });

  it("uses PlugsConnected for third-party MCP servers and wrench for unknown bare tools", () => {
    expect(glyphFor("github.create_issue")).toBe(PlugsConnectedIcon);
    expect(glyphFor("mcp_github")).toBe(PlugsConnectedIcon);
    expect(glyphFor("mystery_tool")).toBe(WrenchIcon);
  });
});

describe("ToolIcon settle animation", () => {
  it("pops when streaming transitions true→false on ok", () => {
    const { container, rerender } = render(
      <ToolIcon name="write" status="ok" streaming />,
    );
    expect(container.querySelector(".tool-icon--pop")).toBeNull();
    rerender(<ToolIcon name="write" status="ok" streaming={false} />);
    expect(container.querySelector(".tool-icon--pop")).toBeTruthy();
  });

  it("pops with the warn colour when streaming transitions true→false on warning", () => {
    const { container, rerender } = render(
      <ToolIcon name="write" status="warning" streaming />,
    );
    expect(container.querySelector(".tool-icon--pop")).toBeNull();
    rerender(<ToolIcon name="write" status="warning" streaming={false} />);
    expect(container.querySelector(".tool-icon--pop")).toBeTruthy();
    expect(container.querySelector(".tool-icon--warn")).toBeTruthy();
  });

  it("stays static when mounted with streaming=false (no transition)", () => {
    const { container } = render(
      <ToolIcon name="write" status="ok" streaming={false} />,
    );
    expect(container.querySelector(".tool-icon--pop")).toBeNull();
  });

  it("plays fail animation when streaming transitions true→false on failed", () => {
    const { container, rerender } = render(
      <ToolIcon name="write" status="failed" streaming />,
    );
    expect(container.querySelector(".tool-icon--fail-anim")).toBeNull();
    rerender(<ToolIcon name="write" status="failed" streaming={false} />);
    expect(container.querySelector(".tool-icon--fail-anim")).toBeTruthy();
  });
});
