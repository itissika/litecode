import { Component, type ErrorInfo, type ReactNode } from "react";

interface ErrorBoundaryProps {
  resetKey?: string | number | null;
  label?: string;
  compact?: boolean;
  onClose?: () => void;
  children?: ReactNode;
}

interface ErrorBoundaryState {
  error: Error | null;
}

/** Isolates render crashes so one card/panel never white-screens the app. */
export class ErrorBoundary extends Component<
  ErrorBoundaryProps,
  ErrorBoundaryState
> {
  state: ErrorBoundaryState = { error: null };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error(
      `[ErrorBoundary${this.props.label ? `: ${this.props.label}` : ""}]`,
      error,
      info.componentStack,
    );
  }

  componentDidUpdate(prevProps: ErrorBoundaryProps): void {
    if (this.state.error && prevProps.resetKey !== this.props.resetKey) {
      this.setState({ error: null });
    }
  }

  private handleReset = (): void => {
    this.setState({ error: null });
  };

  render(): ReactNode {
    const { error } = this.state;
    if (!error) return this.props.children;
    const { label, compact, onClose } = this.props;
    return (
      <div
        role="alert"
        className={
          compact
            ? "settings-card space-y-2 border border-(--_dk-red-500)/40 p-3 text-xs"
            : "flex h-full min-h-[160px] flex-col items-center justify-center gap-3 px-4 py-6 text-center text-(--_dk-text-muted)"
        }
      >
        <p className="font-medium text-(--_dk-red-500)">
          {label ? `${label} failed to render` : "Something went wrong"}
        </p>
        <p className="max-w-md break-words font-mono text-dk-xs text-(--_dk-text-disabled)">
          {error.message || String(error)}
        </p>
        <div className="flex items-center gap-2">
          <button
            type="button"
            className="btn btn-sm"
            onClick={this.handleReset}
          >
            Retry
          </button>
          {onClose ? (
            <button
              type="button"
              className="btn-ghost btn-sm"
              onClick={onClose}
            >
              Close
            </button>
          ) : null}
        </div>
      </div>
    );
  }
}
