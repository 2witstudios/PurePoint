// The machine's simulators: choose the one to show, set up PurePoint's own, turn one off, or
// read what is missing (port of apps/shared/Simulator/SimPicker.swift). A tab still choosing
// shows it whole; a pane showing a simulator opens it from its name.
import { useEffect, useState } from 'react';
import type { SimInfo, SimPlatform, SimSupport } from '../../protocol';
import {
  SIM_PLATFORMS,
  isTablet,
  platformTitle,
  simDetail,
  supportNotes,
} from '../../model/sim.ts';
import { errorText } from '../../state/liveSession.ts';
import {
  type SimListing,
  type SimRequest,
  listSims,
  openSim,
  shutDownSim,
} from '../../state/simSession.ts';
import { Icon } from '../../theme/Icon.tsx';

/** How often an open picker lists again: another pane or an agent may turn one on or off. */
export const SIM_PICKER_REFRESH_MS = 3000;

export interface SimPickerProps {
  projectRoot: string;
  request: SimRequest;
  /** The project runs on a Windows machine: iOS needs a Mac. */
  onWindows: boolean;
  /** False for a person who may only watch: nothing can be turned on or off. */
  drives: boolean;
  /** The simulator this pane shows, if any. */
  currentSimId: string | null;
  agentName: (agentId: string) => string | null;
  /** The person chose `sim` (turned on first when it was off). */
  onChoose: (sim: SimInfo) => void;
}

/** What a platform this machine can't run says (on Windows, iOS needs a Mac). */
function unsupported(entry: SimSupport, onWindows: boolean): string {
  return supportNotes([entry], onWindows)[0] ?? 'Not available on this machine.';
}

export function SimPicker({
  projectRoot,
  request,
  onWindows,
  drives,
  currentSimId,
  agentName,
  onChoose,
}: SimPickerProps) {
  const [list, setList] = useState<SimListing | null>(null);
  const [listError, setListError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  /** Bumped by Try Again and after a shut-down: lists again now. */
  const [generation, setGeneration] = useState(0);

  useEffect(() => {
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const refresh = () => {
      listSims(request, projectRoot)
        .then(
          (listing) => {
            if (cancelled) return;
            setList(listing);
            setListError(null);
          },
          (error: unknown) => {
            if (!cancelled) setListError(errorText(error));
          },
        )
        .finally(() => {
          if (!cancelled) timer = setTimeout(refresh, SIM_PICKER_REFRESH_MS);
        });
    };
    refresh();
    return () => {
      cancelled = true;
      if (timer !== null) clearTimeout(timer);
    };
  }, [projectRoot, request, generation]);

  const run = (work: () => Promise<void>) => {
    setAsking(true);
    setProblem(null);
    work().then(
      () => {
        setAsking(false);
      },
      (error: unknown) => {
        setAsking(false);
        setProblem(errorText(error));
      },
    );
  };

  const choose = (sim: SimInfo) => {
    if (sim.power !== 'off') {
      onChoose(sim);
      return;
    }
    run(async () => {
      onChoose(await openSim(request, projectRoot, { sim: sim.sim_id }));
    });
  };

  const setUp = (platform: SimPlatform) => {
    run(async () => {
      onChoose(await openSim(request, projectRoot, { platform }));
    });
  };

  const turnOff = (sim: SimInfo) => {
    run(async () => {
      await shutDownSim(request, projectRoot, sim.sim_id);
      setGeneration((value) => value + 1);
    });
  };

  if (list === null) {
    return (
      <div className="sim-picker" data-testid="sim-picker">
        {listError === null ? (
          <div className="browser-overlay">
            <span className="browser-spinner" aria-hidden="true" />
            <span className="browser-overlay-text">Looking for simulators…</span>
          </div>
        ) : (
          <div className="browser-overlay browser-message" role="alert">
            <span className="browser-overlay-text">{listError}</span>
            <button
              type="button"
              className="browser-message-button"
              onClick={() => {
                setGeneration((value) => value + 1);
              }}
            >
              Try Again
            </button>
          </div>
        )}
      </div>
    );
  }

  if (list.sims.length === 0 && !list.support.some((entry) => entry.available)) {
    return (
      <div className="sim-picker" data-testid="sim-picker">
        <div className="browser-overlay browser-message" data-testid="sim-missing">
          <Icon name="iphone.slash" size={28} className="browser-message-icon" />
          <span className="sim-picker-title">This machine can’t run simulators yet</span>
          {supportNotes(list.support, onWindows).map((note) => (
            <span key={note} className="browser-overlay-text sim-picker-note">
              {note}
            </span>
          ))}
        </div>
      </div>
    );
  }

  return (
    <div className="sim-picker" data-testid="sim-picker">
      {SIM_PLATFORMS.map((platform) => {
        const sims = list.sims.filter((sim) => sim.platform === platform);
        const support = list.support.find((entry) => entry.platform === platform);
        if (sims.length === 0 && support === undefined) return null;
        return (
          <section
            key={platform}
            className="sim-picker-section"
            aria-label={platformTitle(platform)}
          >
            <h3 className="sim-picker-heading">{platformTitle(platform)}</h3>
            <ul className="sim-picker-list">
              {sims.map((sim) => (
                <li key={sim.sim_id} className="sim-picker-item">
                  <button
                    type="button"
                    className="sim-picker-row"
                    // Turning one on needs more than watching.
                    disabled={asking || (!drives && sim.power === 'off')}
                    onClick={() => {
                      choose(sim);
                    }}
                  >
                    <span className="sim-picker-icon" data-on={sim.power === 'on'}>
                      <Icon name={isTablet(sim) ? 'ipad' : 'iphone'} size={16} />
                    </span>
                    <span className="sim-picker-text">
                      <span className="sim-picker-name">{sim.name}</span>
                      <span className="sim-picker-detail">{simDetail(sim, agentName)}</span>
                    </span>
                    {sim.sim_id === currentSimId && (
                      <Icon name="checkmark" size={14} label="Shown here" />
                    )}
                  </button>
                  {drives && sim.power === 'on' && (
                    <button
                      type="button"
                      className="browser-toolbar-button"
                      aria-label={`Shut down ${sim.name}`}
                      title={`Shut down ${sim.name}`}
                      disabled={asking}
                      onClick={() => {
                        turnOff(sim);
                      }}
                    >
                      <Icon name="power" size={14} />
                    </button>
                  )}
                </li>
              ))}
            </ul>
            {support !== undefined && !support.available ? (
              <p className="sim-picker-note">{unsupported(support, onWindows)}</p>
            ) : (
              sims.length === 0 &&
              drives && (
                <button
                  type="button"
                  className="browser-message-button sim-picker-setup"
                  disabled={asking}
                  onClick={() => {
                    setUp(platform);
                  }}
                >
                  {platform === 'ios' ? 'Set Up an iPhone' : 'Set Up an Android Phone'}
                </button>
              )
            )}
          </section>
        );
      })}
      {onWindows && !list.support.some((entry) => entry.platform === 'ios') && (
        <p className="sim-picker-note">{supportNotes([], true)[0]}</p>
      )}
      {problem !== null && (
        <p className="sim-picker-problem" role="alert">
          {problem}
        </p>
      )}
    </div>
  );
}
