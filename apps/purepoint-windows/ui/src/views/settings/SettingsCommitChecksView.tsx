// Settings › Commit checks: the commands that must pass before Git commits or pushes, for each
// project on this machine (`commitChecks` in its .pu/config.yaml). The project lists them; which
// ones are on is this machine's choice, and they start off, so a command from a repository never
// runs by itself. The active project is listed read-only when it is on another machine.
import { useEffect, useState } from 'react';
import { useStore } from 'zustand';
import { refusalText } from '../../model/meshErrors.ts';
import type { CommitCheck, Response } from '../../protocol';
import { type DaemonRequester, describeRequestError } from '../../services/daemonConnection.ts';
import type { AppState } from '../../state/appState.ts';
import { SettingsCaption, SettingsGroup, SettingsToggle } from './SettingsGroup.tsx';

type CommitChecks = Extract<Response, { type: 'commit_checks' }>;

const PHASES: readonly { readonly phase: CommitCheck['phase']; readonly title: string }[] = [
  { phase: 'before_commit', title: 'Before commit' },
  { phase: 'before_push', title: 'Before push' },
];

/** Shown only while a check is on: with none on, PurePoint keeps no hooks in the project. */
const HOOKS_TEXT: Readonly<Record<CommitChecks['hooks'], string | null>> = {
  installed: null,
  custom_hooks_path: 'Not installed: this project has its own Git hooks folder.',
  not_installed: 'Not installed: Git won’t run these.',
};

/** "5 min", "90 sec". */
const limitText = (seconds: number): string =>
  seconds % 60 === 0 ? `${String(seconds / 60)} min` : `${String(seconds)} sec`;

type CommitCheckRequest =
  | { readonly type: 'commit_checks_get' }
  | ({ readonly type: 'commit_check_set' } & Pick<CommitCheck, 'phase' | 'command' | 'enabled'>);

async function askCommitChecks(
  client: DaemonRequester,
  projectRoot: string,
  request: CommitCheckRequest,
): Promise<CommitChecks> {
  const response = await client.send({ ...request, project_root: projectRoot });
  if (response.type === 'commit_checks') return response;
  throw new Error(response.type === 'error' ? refusalText(response) : 'Unexpected reply');
}

export function CommitChecksPane({
  client,
  projectRoot,
  projectName,
  remote,
}: {
  client: DaemonRequester;
  projectRoot: string;
  projectName: string;
  /** Another machine's project: only that machine turns its checks on. */
  remote: boolean;
}) {
  const [report, setReport] = useState<CommitChecks | null>(null);
  const [error, setError] = useState<string | null>(null);
  const settle = (request: Promise<CommitChecks>, isCurrent: () => boolean = () => true) => {
    request.then(
      (next) => {
        if (!isCurrent()) return;
        setReport(next);
        setError(null);
      },
      (failure: unknown) => {
        if (isCurrent()) setError(describeRequestError(failure));
      },
    );
  };
  useEffect(() => {
    let current = true;
    settle(askCommitChecks(client, projectRoot, { type: 'commit_checks_get' }), () => current);
    return () => {
      current = false;
    };
  }, [client, projectRoot]);

  const hooks = report?.checks.some((check) => check.enabled) ? HOOKS_TEXT[report.hooks] : null;
  return (
    <section className="settings-commit-project" aria-label={projectName}>
      <h3>{projectName}</h3>
      {remote && <SettingsCaption>Switch them in Settings on that computer.</SettingsCaption>}
      {error !== null && (
        <p className="settings-error" role="alert">
          {error}
        </p>
      )}
      {hooks !== null && <p className="settings-warning">{hooks}</p>}
      {report?.checks.length === 0 && (
        <SettingsCaption>None. Add them to .pu/config.yaml.</SettingsCaption>
      )}
      {PHASES.map(({ phase, title }) => {
        const checks = report?.checks.filter((check) => check.phase === phase) ?? [];
        if (checks.length === 0) return null;
        return (
          <SettingsGroup key={phase} label={title}>
            {checks.map((check, index) => (
              <div key={`${check.command}:${String(index)}`} className="settings-commit-check">
                {/* An entry with no command has only its error to show. */}
                {check.command !== '' && (
                  <SettingsToggle
                    label={check.command}
                    checked={check.enabled}
                    disabled={remote || (check.error !== null && !check.enabled)}
                    onChange={(enabled) => {
                      settle(
                        askCommitChecks(client, projectRoot, {
                          type: 'commit_check_set',
                          phase,
                          command: check.command,
                          enabled,
                        }),
                      );
                    }}
                  />
                )}
                {check.error === null ? (
                  <SettingsCaption>{`Up to ${limitText(check.timeout_secs)}`}</SettingsCaption>
                ) : (
                  <p className="settings-error">{check.error}</p>
                )}
              </div>
            ))}
          </SettingsGroup>
        );
      })}
    </section>
  );
}

export function SettingsCommitChecksView({ app }: { app: AppState }) {
  const active = useStore(app.store, (state) => state.activeProjectRoot);
  const projects = app.projects.filter(
    (project) => !project.isRemote || project.projectRoot === active,
  );
  return (
    <div className="settings-pane" data-testid="settings-commit-checks">
      <SettingsCaption>
        They must pass before Git commits or pushes. Each computer turns on its own.
      </SettingsCaption>
      {projects.length === 0 && (
        <SettingsCaption>Open a project to see its commit checks.</SettingsCaption>
      )}
      {projects.map((project) => (
        <CommitChecksPane
          key={project.projectId}
          client={project.client}
          projectRoot={project.projectRoot}
          projectName={project.projectName}
          remote={project.isRemote}
        />
      ))}
    </div>
  );
}
