import { create } from 'zustand';
import type { SystemOverview } from '../types';

type NetSpeed = Record<string, { rx: number; tx: number }>;

interface DeviceStore {
  data: SystemOverview | null;
  history: SystemOverview[];
  netSpeed: NetSpeed;
  connected: boolean;
  setData: (data: SystemOverview) => void;
  setConnected: (connected: boolean) => void;
}

function computeNetSpeed(prev: SystemOverview | null, next: SystemOverview): NetSpeed {
  const speeds: NetSpeed = {};
  for (const iface of next.network) {
    const before = prev?.network.find((n) => n.name === iface.name);
    const dt = prev ? next.timestamp - prev.timestamp : 0;
    speeds[iface.name] =
      before && dt > 0
        ? {
            rx: Math.max(0, (iface.rx_bytes - before.rx_bytes) / dt),
            tx: Math.max(0, (iface.tx_bytes - before.tx_bytes) / dt),
          }
        : { rx: 0, tx: 0 };
  }
  return speeds;
}

export const useDeviceStore = create<DeviceStore>((set) => ({
  data: null,
  history: [],
  netSpeed: {},
  connected: false,
  setData: (data) =>
    set((state) => ({
      data,
      netSpeed: computeNetSpeed(state.data, data),
      history: [...state.history.slice(-299), data],
    })),
  setConnected: (connected) => set({ connected }),
}));
