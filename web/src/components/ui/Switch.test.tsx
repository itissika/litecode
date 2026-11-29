import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { Switch } from "./Switch";

afterEach(cleanup);

describe("Switch", () => {
  it("exposes switch semantics and reports the next state", () => {
    const onChange = vi.fn();
    render(<Switch checked={false} onChange={onChange} aria-label="Test switch" />);
    const control = screen.getByRole("switch", { name: "Test switch" });

    expect(control.getAttribute("aria-checked")).toBe("false");
    expect(control.querySelector(".ui-switch-icon")).toBeNull();
    fireEvent.click(control);
    expect(onChange).toHaveBeenCalledWith(true);
  });

  it("renders only the icon for the current state", () => {
    const { rerender } = render(
      <Switch
        checked
        onChange={() => {}}
        onIcon={<span data-testid="on-icon" />}
        offIcon={<span data-testid="off-icon" />}
      />,
    );
    expect(screen.getByTestId("on-icon")).toBeTruthy();
    expect(screen.queryByTestId("off-icon")).toBeNull();

    rerender(
      <Switch
        checked={false}
        onChange={() => {}}
        onIcon={<span data-testid="on-icon" />}
        offIcon={<span data-testid="off-icon" />}
      />,
    );
    expect(screen.getByTestId("off-icon")).toBeTruthy();
    expect(screen.queryByTestId("on-icon")).toBeNull();
  });

  it("does not toggle when disabled or when the click is prevented", () => {
    const onChange = vi.fn();
    const { rerender } = render(
      <Switch checked={false} onChange={onChange} disabled aria-label="Disabled" />,
    );
    fireEvent.click(screen.getByRole("switch", { name: "Disabled" }));
    expect(onChange).not.toHaveBeenCalled();

    rerender(
      <Switch
        checked={false}
        onChange={onChange}
        aria-label="Prevented"
        onClick={(event) => event.preventDefault()}
      />,
    );
    fireEvent.click(screen.getByRole("switch", { name: "Prevented" }));
    expect(onChange).not.toHaveBeenCalled();
  });
});
