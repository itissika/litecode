import { createContext, useContext, type ReactNode } from "react";

/**
 * Whether the panel that owns this transcript is on screen.
 *
 * Dockview keeps every open panel mounted (`defaultRenderer: "always"`)
 * and hides the inactive ones with `display: none`. Their React tree keeps
 * running: store flushes, timers, markdown parses. A streaming transcript is
 * the expensive one, so the streaming clock reads this flag and shows the
 * authoritative text instead of animating while the panel is not visible.
 *
 * The default is `true`: anything rendered outside a panel (toasts, knowledge
 * documents, tests) behaves exactly as before.
 */
const PanelVisibleContext = createContext(true);

/** Tier 1 workspaces are `visibility: hidden`; this flag comes from the stage. */
const WorkspaceVisibleContext = createContext(true);

/** The dock that owns this subtree; null outside a workspace stage. */
const DockWorkspaceIdContext = createContext<string | null>(null);

export function PanelVisibilityProvider({
  active,
  children,
}: {
  active: boolean;
  children: ReactNode;
}) {
  return (
    <PanelVisibleContext.Provider value={active}>
      {children}
    </PanelVisibleContext.Provider>
  );
}

export function WorkspaceVisibilityProvider({
  visible,
  workspaceId,
  children,
}: {
  visible: boolean;
  workspaceId: string;
  children: ReactNode;
}) {
  return (
    <WorkspaceVisibleContext.Provider value={visible}>
      <DockWorkspaceIdContext.Provider value={workspaceId}>
        {children}
      </DockWorkspaceIdContext.Provider>
    </WorkspaceVisibleContext.Provider>
  );
}

export function useWorkspaceVisible(): boolean {
  return useContext(WorkspaceVisibleContext);
}

/**
 * Owning workspace of the current dock, stable across workspace switches.
 * Empty only outside a workspace subtree (toasts, unit harnesses).
 */
export function useDockWorkspaceId(): string {
  return useContext(DockWorkspaceIdContext) ?? "";
}

/** A panel only runs streaming/polling when it and its workspace are visible. */
export function usePanelVisible(): boolean {
  const panelVisible = useContext(PanelVisibleContext);
  const workspaceVisible = useContext(WorkspaceVisibleContext);
  return panelVisible && workspaceVisible;
}
