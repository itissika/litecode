import type { IDockviewPanelProps } from "dockview-react";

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

export const panelComponents: Record<
  string,
  React.FunctionComponent<IDockviewPanelProps>
> = {
  filetree: FileTreePanel,
  gallery: LazyGalleryPanel,
  search: LazySearchPanel,
  git: LazyGitPanel,
  knowledge: LazyKnowledgePanel,
  knowledgeGraph: LazyKnowledgeGraphPanel,
  editor: LazyEditorPanel,
  agent: AgentPanel,
  subagent: LazySubagentPanel,
  about: LazyAboutPanel, // registered; not in the default layout, kept for a future standalone panel
  terminal: LazyTerminalPanel,
  browser: LazyBrowserPanel,
  apps: LazyAppsPanel,
  appview: LazyAppViewPanel,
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
