import { useCallback, useEffect, useRef, useState } from "react";
import { FolderSimple } from "@phosphor-icons/react";

import i18n from "../i18n";
import { FloatingDialog } from "../dockview/components/FloatingDialog";

interface RemoteFolderDialogProps {
  visible: boolean;
  onClose: () => void;
  /** Returns an error string if mounting failed (keeps dialog open), or null/undefined on success. */
  onSelect: (remoteRoot: string) => Promise<string | null | void> | string | null | void;
}

function joinRemotePath(home: string, rel: string): string {
  const base = home.replace(/\/+$/, "");
  if (!rel || rel === ".") return base || "/";
  return `${base}/${rel.replace(/^\/+/, "")}`;
}

/** Directory browser for mounting another workspace inside a dedicated remote window. */
export function RemoteFolderDialog({
  visible,
  onClose,
  onSelect,
}: RemoteFolderDialogProps) {
  const [remotePath, setRemotePath] = useState(".");
  const [home, setHome] = useState("");
  const [entries, setEntries] = useState<Array<{ name: string }>>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const reqSeqRef = useRef(0);

  const loadDir = useCallback(async (nextPath: string) => {
    const listDirs = window.litecode?.listActiveRemoteDirs;
    if (typeof listDirs !== "function") {
      setError("Remote directory listing is unavailable.");
      return;
    }
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await listDirs(nextPath);
      if (seq !== reqSeqRef.current) return;
      setRemotePath(res.path || ".");
      setHome(res.home || "");
      const sorted = (Array.isArray(res.entries) ? res.entries : [])
        .slice()
        .sort((a, b) => a.name.localeCompare(b.name));
      setEntries(sorted);
      setSelected(null);
    } catch (err) {
      if (seq !== reqSeqRef.current) return;
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      if (seq === reqSeqRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (visible) {
      setRemotePath(".");
      setHome("");
      setEntries([]);
      setSelected(null);
      setError(null);
      setSubmitting(false);
      void loadDir(".");
    }
  }, [visible, loadDir]);

  const goUp = () => {
    const parts = remotePath.split("/").filter(Boolean);
    parts.pop();
    void loadDir(parts.join("/") || ".");
  };

  const enterDir = (name: string) => {
    const next = remotePath === "." ? name : `${remotePath}/${name}`;
    void loadDir(next);
  };

  const handleConfirm = async () => {
    if (submitting) return;
    const rel = selected
      ? remotePath === "."
        ? selected
        : `${remotePath}/${selected}`
      : remotePath;
    if (!rel || rel === ".") {
      setError(i18n.t("hub.status.pickFolderInHome"));
      return;
    }
    const target = joinRemotePath(home, rel);
    setSubmitting(true);
    setError(null);
    try {
      const err = await onSelect(target);
      if (typeof err === "string" && err.trim()) {
        setError(err);
        return;
      }
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSubmitting(false);
    }
  };

  const currentDisplay = home ? joinRemotePath(home, remotePath) : remotePath;

  return (
    <FloatingDialog
      visible={visible}
      title={i18n.t("session.remoteFolderTitle")}
      defaultWidth={520}
      defaultHeight={420}
      onClose={onClose}
    >
      <div className="flex h-full flex-col gap-2 p-3 text-xs">
        <div className="flex items-center justify-between gap-2 rounded border border-(--_dk-line) bg-(--_dk-sidepanel) px-2 py-1 font-mono text-[11px] text-(--_dk-text-secondary)">
          <span className="min-w-0 truncate" title={currentDisplay}>
            {currentDisplay}
          </span>
          {selected && (
            <button
              type="button"
              onClick={() => enterDir(selected)}
              className="shrink-0 rounded border border-(--_dk-line-visible) px-2 py-0.5 text-[11px] text-(--_dk-text-primary) hover:bg-(--_dk-ix-bg-hover)"
            >
              {i18n.t("hub.remote.openSelected")}
            </button>
          )}
        </div>
        {error && (
          <p className="text-[11px] text-(--_dk-ix-danger-fg)" role="alert">
            {error}
          </p>
        )}
        <div className="min-h-0 flex-1 overflow-y-auto rounded border border-(--_dk-line) bg-(--_dk-root) p-1">
          {loading ? (
            <p className="p-2 text-(--_dk-text-muted)">
              {i18n.t("session.remoteFolderLoading")}
            </p>
          ) : (
            <div className="flex flex-col gap-0.5">
              {remotePath !== "." && (
                <button
                  type="button"
                  onClick={goUp}
                  className="flex items-center gap-1.5 rounded px-2 py-1 text-left text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover)"
                >
                  <FolderSimple size={13} className="shrink-0 text-(--_dk-text-muted)" />
                  <span>..</span>
                </button>
              )}
              {entries.length === 0 && (
                <p className="p-2 text-(--_dk-text-muted)">
                  {i18n.t("session.remoteFolderEmpty")}
                </p>
              )}
              {entries.map((entry) => {
                const active = selected === entry.name;
                return (
                  <button
                    key={entry.name}
                    type="button"
                    onClick={() => setSelected((cur) => (cur === entry.name ? null : entry.name))}
                    onDoubleClick={() => enterDir(entry.name)}
                    className={`flex items-center gap-1.5 rounded px-2 py-1 text-left ${
                      active
                        ? "bg-(--_dk-ix-bg-selected) text-(--_dk-text-primary)"
                        : "text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover)"
                    }`}
                  >
                    <FolderSimple size={13} className="shrink-0 text-(--_dk-text-muted)" />
                    <span className="min-w-0 truncate">{entry.name}</span>
                  </button>
                );
              })}
            </div>
          )}
        </div>
        <div className="flex justify-end gap-2 pt-1">
          <button
            type="button"
            disabled={submitting}
            onClick={onClose}
            className="rounded px-3 py-1 text-(--_dk-text-secondary) hover:bg-(--_dk-ix-bg-hover) disabled:opacity-50"
          >
            {i18n.t("hub.remote.cancel")}
          </button>
          <button
            type="button"
            disabled={loading || submitting || !home || Boolean(error && !selected && remotePath === ".")}
            onClick={() => void handleConfirm()}
            className="rounded border border-(--_dk-line-visible) px-3 py-1 text-(--_dk-text-primary) hover:bg-(--_dk-ix-bg-hover) disabled:opacity-50"
          >
            {i18n.t("session.remoteFolderUse")}
          </button>
        </div>
      </div>
    </FloatingDialog>
  );
}
