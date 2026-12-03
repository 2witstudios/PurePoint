import { useEffect, useState } from 'react';
import type { PointGuardServiceState } from '../../state/pointGuardService.ts';
import type { JsonValue } from '../../model/piChatDomain.ts';
import { SettingsCaption, SettingsGroup } from './SettingsGroup.tsx';

const descriptions = {
  native: 'Use the bundled Pi runtime and its saved conversations.',
  pi: 'Choose the installed Pi ACP adapter executable, such as pi-acp from @rivet-dev/pi-acp.',
  claude:
    'Choose the installed claude-agent-acp executable from @agentclientprotocol/claude-agent-acp.',
  custom:
    'Choose a local Agent Client Protocol v1 stdio executable. Sign in with its own setup tools.',
};
type Backend = keyof typeof descriptions;

function fields(reply: JsonValue): { kind: Backend; command: string; args: string } {
  if (reply === null || typeof reply !== 'object' || Array.isArray(reply))
    throw new Error('Invalid backend settings.');
  const { backend } = reply;
  if (backend === null) return { kind: 'native', command: '', args: '' };
  if (backend === undefined || typeof backend !== 'object' || Array.isArray(backend))
    throw new Error('Invalid adapter settings.');
  const { kind, command, args } = backend;
  if (kind !== 'pi' && kind !== 'claude' && kind !== 'custom')
    throw new Error('Unsupported ACP backend.');
  return {
    kind,
    command: typeof command === 'string' ? command : '',
    args: Array.isArray(args) ? args.filter((value) => typeof value === 'string').join('\n') : '',
  };
}

export function PointGuardBackendSettings({ service }: { service: PointGuardServiceState }) {
  const [kind, setKind] = useState<Backend>('native');
  const [command, setCommand] = useState('');
  const [args, setArgs] = useState('');
  const [loaded, setLoaded] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let gone = false;
    void service
      .request('backend.get')
      .then((reply) => {
        if (gone) return;
        const saved = fields(reply);
        setKind(saved.kind);
        setCommand(saved.command);
        setArgs(saved.args);
        setLoaded(true);
      })
      .catch((cause: unknown) => {
        if (!gone) setError(cause instanceof Error ? cause.message : String(cause));
      });
    return () => {
      gone = true;
    };
  }, [service]);

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      await service.request('backend.configure', {
        kind,
        command: command.trim(),
        args: args.split('\n').filter((arg) => arg !== ''),
      });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  return (
    <SettingsGroup label="Chat backend">
      <form
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <fieldset className="settings-form" disabled={!loaded || saving}>
          <label className="settings-field-row">
            <span>Backend</span>
            <select
              aria-label="Point Guard backend"
              value={kind}
              onChange={(event) => {
                setKind(event.target.value as Backend);
                setCommand('');
                setArgs('');
              }}
            >
              <option value="native">Pi</option>
              <option value="pi">Pi (ACP)</option>
              <option value="claude">Claude Code (ACP)</option>
              <option value="custom">Custom ACP agent</option>
            </select>
          </label>
          {kind !== 'native' && (
            <>
              <label className="settings-field-row">
                <span>Adapter path</span>
                <input
                  className="settings-text-field"
                  required
                  value={command}
                  onChange={(event) => {
                    setCommand(event.target.value);
                  }}
                />
              </label>
              <label className="settings-field-row">
                <span>Arguments, one per line</span>
                <textarea
                  className="settings-text-field"
                  value={args}
                  onChange={(event) => {
                    setArgs(event.target.value);
                  }}
                />
              </label>
            </>
          )}
          <SettingsCaption>{descriptions[kind]}</SettingsCaption>
          <button type="submit" className="settings-button">
            {saving ? 'Applying…' : 'Apply backend'}
          </button>
        </fieldset>
      </form>
      {error !== null && (
        <p className="settings-error" role="alert">
          {error}
        </p>
      )}
    </SettingsGroup>
  );
}
