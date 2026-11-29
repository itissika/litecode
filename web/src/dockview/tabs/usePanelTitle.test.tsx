import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { usePanelTitle, useSyncPanelTitle } from "./usePanelTitle";

afterEach(cleanup);

function Probe({
  api,
  fallback,
  syncTitle,
}: {
  api: Parameters<typeof usePanelTitle>[0];
  fallback: string;
  syncTitle?: string;
}) {
  const title = usePanelTitle(api, fallback);
  useSyncPanelTitle(api, syncTitle ?? "");
  return <span data-testid="title">{title}</span>;
}

describe("usePanelTitle / useSyncPanelTitle", () => {
  it("tracks api.title, reacts to onDidTitleChange, and falls back when blank", () => {
    let listener: ((event: { title: string }) => void) | null = null;
    const dispose = vi.fn();
    const api = {
      title: "Initial",
      onDidTitleChange: vi.fn((cb: (event: { title: string }) => void) => {
        listener = cb;
        return { dispose };
      }),
      setTitle: vi.fn(),
    };

    const { unmount } = render(<Probe api={api} fallback="Fallback" />);
    expect(screen.getByTestId("title").textContent).toBe("Initial");

    act(() => listener?.({ title: "Updated" }));
    expect(screen.getByTestId("title").textContent).toBe("Updated");

    act(() => listener?.({ title: "" }));
    expect(screen.getByTestId("title").textContent).toBe("Fallback");

    unmount();
    expect(dispose).toHaveBeenCalledTimes(1);
  });

  it("writes api.setTitle only when the target title differs", () => {
    const setTitle = vi.fn();
    const api = { title: "Same", setTitle };
    const { rerender } = render(<Probe api={api} fallback="Fallback" syncTitle="Same" />);
    expect(setTitle).not.toHaveBeenCalled();

    rerender(<Probe api={api} fallback="Fallback" syncTitle="Changed" />);
    expect(setTitle).toHaveBeenCalledWith("Changed");
  });
});
