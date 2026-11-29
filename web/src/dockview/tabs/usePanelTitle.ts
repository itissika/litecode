import { useEffect, useState } from "react";
import type { DockviewPanelApi } from "dockview-react";

type PanelTitleApi = {
  title?: string;
  onDidTitleChange?: DockviewPanelApi["onDidTitleChange"];
  setTitle?: DockviewPanelApi["setTitle"];
};

export function usePanelTitle(api: PanelTitleApi, fallback: string): string {
  const [title, setTitle] = useState(() => api.title || fallback);

  useEffect(() => {
    setTitle(api.title || fallback);
    const sub = api.onDidTitleChange?.((event) => {
      setTitle(event.title || fallback);
    });
    return () => sub?.dispose();
  }, [api, fallback]);

  return title;
}

export function useSyncPanelTitle(api: PanelTitleApi, title: string): void {
  useEffect(() => {
    if (!title || api.title === title) return;
    api.setTitle?.(title);
  }, [api, title]);
}
