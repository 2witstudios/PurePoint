// Port of apps/purepoint-macos/purepoint-macos/Views/Settings/LaunchAtLoginRow.swift.
//
// Difference from Swift: the daemon goes on without the app here, so the caption speaks of a
// restart instead of the open app.
import { useEffect } from 'react';
import { useStore } from 'zustand';
import {
  chooseLaunchAtLogin,
  launchAtLoginStore,
  openStartupApps,
  refreshLaunchAtLogin,
} from '../../services/launchAtLogin.ts';
import { SettingsCaption, SettingsToggle } from './SettingsGroup.tsx';

export function LaunchAtLoginRow() {
  const { state, failure } = useStore(launchAtLoginStore);

  useEffect(() => {
    const refresh = () => void refreshLaunchAtLogin();
    refresh();
    // It may have been changed in Windows' settings meanwhile.
    window.addEventListener('focus', refresh);
    return () => {
      window.removeEventListener('focus', refresh);
    };
  }, []);

  return (
    <>
      <SettingsToggle
        label="Launch at login"
        checked={state?.on ?? false}
        disabled={state === null}
        onChange={(on) => void chooseLaunchAtLogin(on)}
      />
      <SettingsCaption>
        After this PC restarts, you have to log in before you can reach its agents from your phone
        and other computers.
      </SettingsCaption>
      {state?.disabled === true && (
        <>
          <p className="settings-caption" role="status">
            Windows doesn’t open PurePoint at login until you allow it.
          </p>
          <button type="button" className="settings-button" onClick={openStartupApps}>
            Open Startup Apps…
          </button>
        </>
      )}
      {failure !== null && (
        <p className="settings-error" role="alert">
          That didn’t work: {failure}
        </p>
      )}
    </>
  );
}
