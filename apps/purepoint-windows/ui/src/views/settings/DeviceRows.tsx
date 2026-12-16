// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/DeviceRows.swift (LANP-12/13,
// LANP-15): the parts every Settings › Devices row shares.
import type { MachineConnectionState } from '../../model/sidebarItem.ts';
import {
  ROUTE_SYMBOLS,
  ROUTE_TITLES,
  deviceSymbol,
  type DeviceEntry,
  type DeviceRoute,
} from '../../state/deviceCatalog.ts';
import { Icon } from '../../theme/Icon.tsx';

/** How a device is reached, as small status badges (never controls). */
export function DeviceRouteBadges({ routes }: { routes: readonly DeviceRoute[] }) {
  return (
    <span
      className="devices-badges"
      role="img"
      aria-label={
        routes.length === 0
          ? 'No routes'
          : 'Reached over ' + routes.map((route) => ROUTE_TITLES[route]).join(' and ')
      }
    >
      {routes.map((route) => (
        <span key={route} className="devices-badge" data-route={route}>
          <Icon name={ROUTE_SYMBOLS[route]} size={10} />
          {ROUTE_TITLES[route]}
        </span>
      ))}
    </span>
  );
}

/** Icon, name, optional secondary line and route badges for one device. */
export function DeviceRowLabel({
  entry,
  caption,
  highlighted = false,
}: {
  entry: DeviceEntry;
  caption?: string;
  highlighted?: boolean;
}) {
  return (
    <div className="devices-label">
      <span className="devices-icon" data-highlighted={highlighted ? 'true' : undefined}>
        <Icon name={deviceSymbol(entry.kind)} size={16} />
      </span>
      <div className="devices-label-text">
        <div className="devices-name-row">
          <span className="devices-name">{entry.name}</span>
          {entry.routes.length > 0 && <DeviceRouteBadges routes={entry.routes} />}
        </div>
        {caption !== undefined && <p className="settings-caption">{caption}</p>}
        {entry.detail !== null && <p className="devices-detail">{entry.detail}</p>}
      </div>
    </div>
  );
}

/** A short connection status for an SSH computer's Devices row (the Swift `deviceStatus`). */
export function machineDeviceStatus(state: MachineConnectionState): string {
  switch (state.kind) {
    case 'connected':
      return state.daemon.kind === 'running' ? 'Connected' : 'Connected · daemon not running';
    case 'connecting':
      return 'Connecting…';
    case 'offline':
      // An untrusted SSH machine outside the mesh says so ("Not in the mesh"), as the sidebar does.
      if (state.label !== undefined) return state.label;
      return state.waitingForNetwork === true ? 'Waiting for a network' : 'Offline';
    case 'disconnected':
      return 'Not connected';
  }
}
