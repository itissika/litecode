import { lazy, Suspense, type ComponentType } from "react";
import type { IDockviewPanelProps } from "dockview-react";

function makeLazyPanel(
  loader: () => Promise<{ default: ComponentType<IDockviewPanelProps<any>> }>,
): React.FunctionComponent<IDockviewPanelProps> {
  const LazyComp = lazy(loader);
  return function LazyDockPanel(props: IDockviewPanelProps) {
    return (
      <Suspense fallback={null}>
        <LazyComp {...props} />
      </Suspense>
    );
  };
}

export const LazyGalleryPanel = makeLazyPanel(() =>
  import("../../components/gallery/GalleryPanel").then((m) => ({ default: m.GalleryPanel })),
);
export const LazySearchPanel = makeLazyPanel(() =>
  import("../panels/SearchPanel").then((m) => ({ default: m.SearchPanel })),
);
export const LazyGitPanel = makeLazyPanel(() =>
  import("../panels/GitPanel").then((m) => ({ default: m.GitPanelHost })),
);
export const LazySubagentPanel = makeLazyPanel(() =>
  import("../panels/SubagentReadOnlyPanel").then((m) => ({ default: m.SubagentReadOnlyPanel })),
);
export const LazyAboutPanel = makeLazyPanel(() =>
  import("../panels/AboutPanel").then((m) => ({ default: m.AboutPanel })),
);
export const LazyBrowserPanel = makeLazyPanel(() =>
  import("../panels/BrowserPanel").then((m) => ({ default: m.BrowserPanel })),
);
export const LazyAppsPanel = makeLazyPanel(() =>
  import("../../components/apps/AppsPanel").then((m) => ({ default: m.AppsPanel })),
);
export const LazyAppViewPanel = makeLazyPanel(() =>
  import("../panels/AppViewPanel").then((m) => ({ default: m.AppViewPanel })),
);
export const LazyKnowledgePanel = makeLazyPanel(() =>
  import("../panels/KnowledgePanel").then((m) => ({ default: m.KnowledgePanel })),
);
export const LazyKnowledgeGraphPanel = makeLazyPanel(() =>
  import("../panels/KnowledgeGraphPanel").then((m) => ({ default: m.KnowledgeGraphPanel })),
);
