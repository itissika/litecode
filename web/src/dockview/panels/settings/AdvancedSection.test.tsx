import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useSettingsStore } from "../../../stores/settingsStore";
import { AdvancedSection } from "./AdvancedSection";

describe("AdvancedSection persist UX", () => {
  const saveLog = vi.fn(async () => undefined);

  beforeEach(() => {
    saveLog.mockClear();
    useSettingsStore.setState({
      log: { level: "info" },
      persistByDoc: {},
      saveLog,
    });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("does not PUT on mount", async () => {
    vi.useFakeTimers();
    render(<AdvancedSection />);
    await vi.advanceTimersByTimeAsync(400);
    expect(saveLog).not.toHaveBeenCalled();
  });

  it("saves log level changes", async () => {
    vi.useFakeTimers();
    render(<AdvancedSection />);
    fireEvent.click(screen.getByRole("button", { name: "info" }));
    fireEvent.click(screen.getByRole("button", { name: "debug" }));
    await vi.advanceTimersByTimeAsync(400);
    expect(saveLog).toHaveBeenCalledWith("debug");
  });
});
