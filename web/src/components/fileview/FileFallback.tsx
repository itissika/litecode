import { useState } from "react";

import { revealInFileManager } from "../../api/workspace";
import { useDockWorkspaceId } from "../../lib/panelVisibility";
import { useConnectionStore } from "../../stores/connectionStore";

/** Shown when the file panel cannot preview a path. */
export function FileFallback({
  path,
  message,
}: {
  path: string;
  message: string;
}) {
  const hostOs = useConnectionStore((s) => s.hostOs);
  const dockWsId = useDockWorkspaceId();
  const [pending, setPending] = useState(false);
  const [openError, setOpenError] = useState<string | null>(null);

  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
      <p className="max-w-md text-sm text-(--_dk-text-secondary)">{message}</p>
      {hostOs === "windows" ? (
        <button
          type="button"
          className="btn btn-sm"
          disabled={pending}
          onClick={() => {
            setPending(true);
            setOpenError(null);
            void revealInFileManager(path, dockWsId || undefined)
              .catch((error: unknown) => {
                setOpenError(
                  error instanceof Error ? error.message : String(error),
                );
              })
              .finally(() => setPending(false));
          }}
        >
          Reveal in file manager
        </button>
      ) : null}
      {openError ? (
        <p className="max-w-md text-xs text-(--_dk-tag-danger-fg)">{openError}</p>
      ) : null}
    </div>
  );
}
