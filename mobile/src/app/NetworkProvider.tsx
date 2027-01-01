import { AppState } from 'react-native';
import { changeNetwork } from '../features/roaming/relayPool';
import NetInfo, { type NetInfoState } from '@react-native-community/netinfo';
import { onlineManager } from '@tanstack/react-query';
import type { PropsWithChildren } from 'react';
import { createContext, useContext, useEffect, useMemo, useState } from 'react';

import { setApiNetworkType } from '../shared/api/nodeReach';
import { logLine } from '../shared/errorReport/journal';

interface NetworkContextValue {
  isOnline: boolean;
  networkType: string;
}

const NetworkContext = createContext<NetworkContextValue>({
  isOnline: true,
  networkType: 'unknown',
});

function connected(value: {
  isConnected: boolean | null;
  isInternetReachable: boolean | null;
}) {
  // Internet probes do not determine LAN or relay reachability.
  return value.isConnected !== false;
}

let lastLogged = '';

/** One journal line per real change: switching Wi-Fi to mobile data explains most sync surprises. */
function noteNetwork(type: string, online: boolean) {
  // A new network may reach the node again: forget its silence right away.
  setApiNetworkType(type);
  const text = `сеть: ${type}, ${online ? 'есть подключение' : 'нет подключения'}`;
  if (text === lastLogged) return;
  lastLogged = text;
  changeNetwork();
  if (online)
    void import('../features/ring/service')
      .then((m) => m.refreshRingRoutes())
      .catch(() => {});
  logLine('info', 'net', text);
}

export function NetworkProvider({ children }: PropsWithChildren) {
  useEffect(() => {
    const refresh = () => {
      if (AppState.currentState === 'active')
        void import('../features/ring/service')
          .then((m) => m.refreshRingRoutes())
          .catch(() => {});
    };
    const timer = setInterval(refresh, 300000);
    const sub = AppState.addEventListener('change', (state) => {
      if (state === 'active') refresh();
    });
    return () => {
      clearInterval(timer);
      sub.remove();
    };
  }, []);
  const [isOnline, setOnline] = useState(true);
  const [networkType, setNetworkType] = useState('unknown');

  useEffect(() => {
    function update(state: NetInfoState) {
      const next = connected(state);
      noteNetwork(state.type, next);
      setOnline(next);
      setNetworkType(state.type);
      onlineManager.setOnline(next);
    }
    const unsubscribe = NetInfo.addEventListener(update);
    void NetInfo.fetch().then(update);
    return unsubscribe;
  }, []);

  const value = useMemo(
    () => ({ isOnline, networkType }),
    [isOnline, networkType],
  );
  return (
    <NetworkContext.Provider value={value}>{children}</NetworkContext.Provider>
  );
}

export function useNetwork() {
  return useContext(NetworkContext);
}
