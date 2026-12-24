// The Agents hub's Triggers tab: trigger presets, each with its triggers and, for a file that can't
// be used, the reason.
import { useStore } from 'zustand';
import { triggersCountText } from '../../model/agentChatTriggers.ts';
import { scopeBadge } from '../../model/agentsHubModels.ts';
import {
  selectedPresetOf,
  type PlacedPreset,
  type TriggerPresetsState,
} from '../../state/triggerPresetsState.ts';
import { Badge, MasterDetail, SectionLabel } from '../agents/hubComponents.tsx';
import { QuietScroll } from '../scrollbar/QuietScroll.tsx';
import { InlineErrorBanner } from '../shell/DaemonErrorBanner.tsx';
import { PresetCreationSheet } from './PresetCreationSheet.tsx';
import { PresetTriggers } from './PresetTriggers.tsx';
import './triggers.css';

export function TriggersTab({
  state,
  projectRoots,
}: {
  state: TriggerPresetsState;
  projectRoots: readonly string[];
}) {
  const { presets, selectedId, creating, error } = useStore(state.store);
  const selected = useStore(state.store, selectedPresetOf);
  return (
    <>
      {error !== null && !creating && (
        <InlineErrorBanner
          message={error}
          onDismiss={() => {
            state.dismissError();
          }}
        />
      )}
      <MasterDetail
        title="Trigger presets"
        items={presets}
        selectedId={selectedId}
        onSelect={(id) => {
          state.select(id);
        }}
        onCreate={() => {
          state.setCreating(true);
        }}
        createLabel="New preset"
        emptyListMessage="No presets yet"
        emptyDetailMessage="Select a preset or create one."
        row={(preset) => (
          <>
            <span className="hub-row-line">
              <span className="hub-row-name">{preset.name}</span>
              <Badge
                text={scopeBadge(preset.scope, preset.projectName)}
                tint={preset.scope === 'global' ? 'blue' : 'green'}
              />
            </span>
            <span className="hub-row-subtitle">
              {preset.error == null ? triggersCountText(preset.triggers.length) : 'Invalid'}
            </span>
          </>
        )}
        detail={
          selected === null ? null : (
            <QuietScroll className="hub-detail-scroll-host" axis="y">
              <PresetDetail
                preset={selected}
                onDelete={() => {
                  void state.delete(projectRoots, selected);
                }}
              />
            </QuietScroll>
          )
        }
      />
      {creating && <PresetCreationSheet state={state} />}
    </>
  );
}

function PresetDetail({ preset, onDelete }: { preset: PlacedPreset; onDelete: () => void }) {
  return (
    <div className="hub-detail-scroll" data-testid="trigger-preset">
      <h3 className="trigger-preset-title">{preset.name}</h3>
      {preset.description !== '' && (
        <p className="hub-secondary trigger-preset-text">{preset.description}</p>
      )}
      {preset.error != null && (
        <p className="trigger-error" role="alert">
          {preset.error}
        </p>
      )}
      {preset.triggers.length > 0 && (
        <section className="hub-code-section" aria-label="Triggers">
          <SectionLabel>Triggers</SectionLabel>
          <PresetTriggers preset={preset} />
        </section>
      )}
      <div className="hub-actions">
        <span className="hub-spacer" />
        <button type="button" className="hub-button hub-destructive" onClick={onDelete}>
          Delete Preset
        </button>
      </div>
    </div>
  );
}
