import { create } from "zustand";

import {
  getDaemonAcpStatus,
  probeDaemonAcp,
  updateDaemonAcpConfig,
  type AcpCliStatusItem,
  type DaemonAcpStatus,
  type PutAcpConfigBody,
} from "../api/acp";

interface AcpState {
  status: DaemonAcpStatus | null;
  loading: boolean;
  probing: boolean;
  saving: boolean;
  error: string | null;
  load: (force?: boolean) => Promise<void>;
  probe: () => Promise<void>;
  updateConfig: (body: PutAcpConfigBody) => Promise<void>;
}

export const useAcpStore = create<AcpState>((set, get) => ({
  status: null,
  loading: false,
  probing: false,
  saving: false,
  error: null,

  load: async (force = false) => {
    if (!force && (get().loading || get().status !== null)) return;
    set({ loading: true, error: null });
    try {
      const status = await getDaemonAcpStatus();
      set({ status, loading: false, error: null });
    } catch (e) {
      set({
        loading: false,
        error: e instanceof Error ? e.message : String(e),
      });
    }
  },

  probe: async () => {
    set({ probing: true, error: null });
    try {
      const status = await probeDaemonAcp();
      set({ status, probing: false, error: null });
    } catch (e) {
      set({
        probing: false,
        error: e instanceof Error ? e.message : String(e),
      });
    }
  },

  updateConfig: async (body: PutAcpConfigBody) => {
    set({ saving: true, error: null });
    try {
      const status = await updateDaemonAcpConfig(body);
      set({ status, saving: false, error: null });
    } catch (e) {
      set({
        saving: false,
        error: e instanceof Error ? e.message : String(e),
      });
    }
  },
}));

export function selectAvailableAcpClis(
  status: DaemonAcpStatus | null,
): AcpCliStatusItem[] {
  if (!status) return [];
  return status.clis.filter((cli) => cli.available);
}
