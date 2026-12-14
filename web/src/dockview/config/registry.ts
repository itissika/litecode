import { createElement } from "react";
import type { IDockviewPanelProps } from "dockview-react";

import { ErrorBoundary } from "../../components/ErrorBoundary";

import { LazyEditorPanel } from "./lazyEditorPanel";
import { LazyTerminalPanel } from "./lazyTerminalPanel";
import {
  LazyAboutPanel,
  LazyAppsPanel,
  LazyAppViewPanel,
  LazyBrowserPanel,
  LazyGalleryPanel,
  LazyGitPanel,
  LazyKnowledgeGraphPanel,
  LazyKnowledgePanel,
  LazySearchPanel,
  LazySubagentPanel,
} from "./lazyPanels";

import { FileTreePanel } from "../panels/FileTreePanel";
import { AgentPanel } from "../panels/AgentPanel";

import { EdgeTab } from "../tabs/EdgeTab";
import { EditorTab } from "../tabs/EditorTab";
import { AgentTab } from "../tabs/AgentTab";
import { AppTab } from "../tabs/AppTab";
import { DefaultTab } from "../tabs/DefaultTab";

function withPanelBoundary(
  label: string,
  Panel: React.FunctionComponent<IDockviewPanelProps>,
): React.FunctionComponent<IDockviewPanelProps> {
  return function GuardedPanel(props: IDockviewPanelProps) {
    return createElement(
      ErrorBoundary,
      {
        label,
        resetKey: props.api?.id,
        onClose: () => props.api?.close?.(),
      },
      createElement(Panel, props),
    );
  };
}

export const panelComponents: Record<
  string,
  React.FunctionComponent<IDockviewPanelProps>
> = {
  filetree: withPanelBoundary("File Tree", FileTreePanel),
  gallery: withPanelBoundary("Gallery", LazyGalleryPanel),
  search: withPanelBoundary("Search", LazySearchPanel),
  git: withPanelBoundary("Source Control", LazyGitPanel),
  knowledge: withPanelBoundary("Knowledge", LazyKnowledgePanel),
  knowledgeGraph: withPanelBoundary("Knowledge Graph", LazyKnowledgeGraphPanel),
  editor: withPanelBoundary("Editor", LazyEditorPanel),
  agent: AgentPanel,
  subagent: withPanelBoundary("Subagent", LazySubagentPanel),
  about: withPanelBoundary("About", LazyAboutPanel),
  terminal: withPanelBoundary("Terminal", LazyTerminalPanel),
  browser: withPanelBoundary("Browser", LazyBrowserPanel),
  apps: withPanelBoundary("Apps", LazyAppsPanel),
  appview: withPanelBoundary("App View", LazyAppViewPanel),
};

export const tabComponents: Record<
  string,
  React.FunctionComponent<IDockviewPanelProps>
> = {
  default: DefaultTab,
  edge: EdgeTab,
  editor: EditorTab,
  agent: AgentTab,
  app: AppTab,
};
