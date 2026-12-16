// Settings › Point Guard (WIN-8.11, WIN-9.5). The Mac pane is `PointGuardSetupView` (providers,
// model, working folder): agent options only; devices and their access are in Settings › Devices
// (mesh only, C47), which `onOpenDevices` opens. Given the
// app's chat, this pane hosts it (WIN-9.5) beside what Windows adds:
// - the owned runtime's connection status, with Start / Stop / Restart (state/pointGuardService.ts);
// - the launch command agents start with and whether they skip permission prompts: Claude's All
//   Projects command and its `--dangerously-skip-permissions` argument, the same machine settings
//   the Agents pane edits (`update_global_agent_settings`).
import { useEffect, useMemo } from 'react';
import { useStore } from 'zustand';
import type { AgentConfigState } from '../../state/agentConfigState.ts';
import { PointGuardServiceState } from '../../state/pointGuardService.ts';
import { SettingsCaption, SettingsGroup, SettingsToggle } from './SettingsGroup.tsx';
import type { PiChatModel } from '../../state/piChat.ts';
import { PointGuardBackendSettings } from './PointGuardBackendSettings.tsx';
import { PointGuardSetupView } from '../chat/PointGuardSetupView.tsx';
import '../chat/pointGuard.css';

export const SKIP_PERMISSIONS_FLAG = '--dangerously-skip-permissions';
const POINT_GUARD_AGENT = 'claude';

/** Whether launch args include the skip-permissions flag as a word. */
export function skipsPermissions(args: string): boolean {
  return args.split(/\s+/).includes(SKIP_PERMISSIONS_FLAG);
}

/** Launch args with the skip-permissions flag added (at the front) or removed. */
export function withSkipPermissions(args: string, skip: boolean): string {
  const words = args.split(/\s+/).filter((word) => word !== '' && word !== SKIP_PERMISSIONS_FLAG);
  return (skip ? [SKIP_PERMISSIONS_FLAG, ...words] : words).join(' ');
}

function describeError(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

export function SettingsPointGuardView({
  config,
  service: injected,
  chat,
  onOpenDevices,
}: {
  config: AgentConfigState;
  service?: PointGuardServiceState;
  /** The app's chat: with it the pane hosts the setup view (provider, model, folder, phones). */
  chat?: PiChatModel;
  /** Opens Settings › Devices. */
  onOpenDevices?: () => void;
}) {
  const service = useMemo(() => injected ?? new PointGuardServiceState(), [injected]);
  const pg = useStore(service.store);
  const agents = useStore(config.store);

  useEffect(() => {
    if (injected !== undefined) return;
    void service.attach().catch((error: unknown) => {
      service.error = describeError(error);
    });
    return () => {
      service.detach();
    };
  }, [service, injected]);

  useEffect(() => {
    void config.loadGlobalSettings();
  }, [config]);

  const status = pg.ready ? 'Connected' : pg.running ? pg.phase : 'Not running';
  const command = agents.machineCommands[POINT_GUARD_AGENT] ?? '';
  const args = agents.machineLaunchArgs[POINT_GUARD_AGENT] ?? '';
  const launchDisabled = !agents.globalSettingsLoaded || agents.isSavingGlobalSettings;
  const saveLaunch = (nextCommand: string, nextArgs: string) =>
    config.updateMachineAgent({
      agentName: POINT_GUARD_AGENT,
      command: nextCommand,
      launchArgs: nextArgs,
      projectRoot: null,
    });

  return (
    <div className="settings-pane" data-testid="settings-point-guard">
      <h2 className="settings-title">Point Guard</h2>

      <SettingsGroup label="Connection">
        <div className="settings-row">
          <span
            className="settings-status-dot"
            data-state={pg.ready ? 'ready' : pg.running ? 'starting' : 'stopped'}
          />
          <span data-testid="point-guard-status">{status}</span>
          <span className="settings-spacer" />
          {pg.running ? (
            <>
              <button type="button" className="settings-button" onClick={() => void service.stop()}>
                Stop Point Guard
              </button>
              <button
                type="button"
                className="settings-button"
                onClick={() => void service.restart()}
              >
                Restart Point Guard
              </button>
            </>
          ) : (
            <button type="button" className="settings-button" onClick={() => void service.start()}>
              Start / Retry
            </button>
          )}
        </div>
        <SettingsCaption>
          Point Guard is included with PurePoint and updated with the app. Your provider and
          conversations are saved on this PC.
        </SettingsCaption>
        {pg.error !== null && <p className="settings-error">{pg.error}</p>}
      </SettingsGroup>

      {pg.ready && <PointGuardBackendSettings service={service} />}

      {chat !== undefined && (
        <SettingsGroup label="Setup">
          <PointGuardSetupView
            service={service}
            chat={chat}
            embedded
            {...(onOpenDevices === undefined ? {} : { onOpenDevices })}
          />
        </SettingsGroup>
      )}

      <SettingsGroup label="Agent launch">
        <fieldset className="settings-form" disabled={launchDisabled}>
          <label className="settings-field-row">
            <span>Launch command</span>
            <input
              className="settings-text-field"
              aria-label="Point Guard launch command"
              placeholder={POINT_GUARD_AGENT}
              spellCheck={false}
              defaultValue={command}
              key={command}
              onBlur={(event) => {
                if (event.target.value !== command) void saveLaunch(event.target.value, args);
              }}
              onKeyDown={(event) => {
                if (event.key === 'Enter') event.currentTarget.blur();
              }}
            />
          </label>
          <SettingsToggle
            label="Skip permission prompts"
            checked={skipsPermissions(args)}
            onChange={(skip) => void saveLaunch(command, withSkipPermissions(args, skip))}
          />
          <SettingsCaption>
            Claude Code agents in projects use {SKIP_PERMISSIONS_FLAG} when this is on. Set the
            Point Guard ACP executable in Chat backend. Worktrees isolate Git state. Claude Code can
            still access your files and network. Edit agent launch settings in Settings › Agents.
          </SettingsCaption>
          {agents.globalError !== null && <p className="settings-error">{agents.globalError}</p>}
        </fieldset>
      </SettingsGroup>
    </div>
  );
}
