import type { IDockviewPanelProps } from "dockview-react";

import { BaseTab, TabIcon, TabTitle } from "./BaseTab";
import { getPanelIcon } from "./icons";
import { usePanelTitle } from "./usePanelTitle";

export function DefaultTab(props: IDockviewPanelProps) {
  const title = usePanelTitle(props.api, props.api.id);
  const Icon = getPanelIcon(props.api.component);
  return (
    <BaseTab onClose={() => props.api.close()}>
      <TabIcon>
        <Icon size={14} weight="regular" />
      </TabIcon>
      <TabTitle>{title}</TabTitle>
    </BaseTab>
  );
}
