import i18n from "../../i18n";

export interface MenuItem {
  label: string;
  items: MenuEntry[];
}

/** Display entry; `id` is the stable action token passed to onAction. */
export type MenuEntry =
  | { id: string; label: string }
  | "separator";

export function buildMenuItems(_sessionMode?: "local" | "remote"): MenuItem[] {
  const hasRemoteWindow =
    typeof window !== "undefined" &&
    typeof window.litecode?.openRemoteWindow === "function";
  const items: MenuEntry[] = [
    ...(hasRemoteWindow
      ? [{ id: "Remote Window", label: i18n.t("menu.remoteWindow") }, "separator" as const]
      : []),
    { id: "Settings...", label: i18n.t("menu.settings") },
    { id: "Theme: Dark", label: i18n.t("menu.themeDark") },
    { id: "Theme: Light", label: i18n.t("menu.themeLight") },
    "separator",
    { id: "About", label: i18n.t("menu.about") },
  ];
  return [{ label: i18n.t("menu.options"), items }];
}
