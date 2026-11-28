import type { IDockviewPanelProps } from "dockview-react";
import { SessionList } from "../../components/SessionList";
import { useDockWorkspaceId } from "../../lib/panelVisibility";

export function SessionListPanel(_props: IDockviewPanelProps) {
  // A background dock's edge panel reads its own bucket, never the active one.
  const workspaceId = useDockWorkspaceId();
  return (
    <div className="flex h-full flex-col">
      <SessionList workspaceId={workspaceId} />
    </div>
  );
}
