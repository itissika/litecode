import { useWorkspaceStore } from "../stores/workspaceStore";
import i18n from "../i18n";

export type SettingsScope = "global" | "workspace";

const PILL =
  "inline-flex min-w-0 max-w-full items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] leading-none";

/** `root` may be a Windows or POSIX path; label falls back to its basename. */
function basename(root: string): string {
  const trimmed = root.replace(/[\\/]+$/, "");
  const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  return cut >= 0 ? trimmed.slice(cut + 1) : trimmed;
}

function isZh(): boolean {
  return (i18n.language ?? "").toLowerCase().startsWith("zh");
}

/** 无本地化键（locale 文件不归本切片），按语言内联一句锁提示。 */
function turnLockHint(): string {
  return isZh()
    ? "回合运行中：工作区设置已锁定，全局设置仍可编辑。"
    : "Turn running: workspace settings are locked, global settings stay editable.";
}

export function SettingsScopeBadge({
  scope,
  className,
}: {
  scope: SettingsScope;
  className?: string;
}) {
  const active = useWorkspaceStore(
    (s) =>
      s.workspaces.find((entry) => entry.workspace_id === s.activeWorkspaceId) ??
      null,
  );
  const name = active
    ? active.display_name?.trim() || basename(active.root)
    : "";
  const turns = active?.active_turns as number | boolean | undefined;
  // Backend sends a count; tolerate a boolean `true` from partial pushes.
  const busy = turns === true || (typeof turns === "number" && turns > 0);

  const label =
    scope === "global"
      ? i18n.t("common.global")
      : name
        ? `${i18n.t("common.workspace")} · ${name}`
        : i18n.t("common.workspace");

  const pill =
    scope === "global"
      ? `${PILL} border-(--_dk-line) bg-(--_dk-ix-bg-hover) text-(--_dk-text-muted)`
      : `${PILL} border-(--_dk-line-visible) bg-(--_dk-overlay) text-(--_dk-text-secondary)`;
  const dot =
    scope === "global"
      ? "bg-(--_dk-text-disabled)"
      : "bg-(--_dk-cat-blue)";

  return (
    <span
      className={`inline-flex min-w-0 items-center gap-1.5 ${className ?? ""}`.trim()}
      data-settings-scope={scope}
    >
      <span className={pill} title={label}>
        <span
          aria-hidden
          className={`h-1.5 w-1.5 shrink-0 rounded-full ${dot}`}
        />
        <span className="truncate">{label}</span>
      </span>
      {scope === "workspace" && busy ? (
        <span
          role="note"
          className="min-w-0 truncate text-[10px] text-(--_dk-amber-500)"
        >
          {turnLockHint()}
        </span>
      ) : null}
    </span>
  );
}
