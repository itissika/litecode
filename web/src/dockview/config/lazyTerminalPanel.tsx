import { lazy, Suspense } from "react";
import type { IDockviewPanelProps } from "dockview-react";

const TerminalPanelLazy = lazy(() =>
  import("../panels/TerminalPanel").then((m) => ({ default: m.TerminalPanel })),
);

export function LazyTerminalPanel(props: IDockviewPanelProps<{ cwd?: string }>) {
  return (
    <Suspense fallback={null}>
      <TerminalPanelLazy {...props} />
    </Suspense>
  );
}
