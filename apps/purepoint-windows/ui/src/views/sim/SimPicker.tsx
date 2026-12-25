// The simulators of the project's machine, to show one in a pane: a tab that is still choosing
// (the palette's or an empty tab's Open Simulator), and the pane's Choose Another.
import { useEffect, useState } from 'react';
import type { SimInfo } from '../../protocol';
import { simSubtitle, sortSims, supportNotes } from '../../model/sim.ts';
import { type SimListing, type SimRequest, listSims, openSim } from '../../state/simSession.ts';
import { Icon } from '../../theme/Icon.tsx';
import { errorText } from '../../state/liveSession.ts';

export interface SimPickerProps {
  projectRoot: string;
  request: SimRequest;
  /** The project runs on a Windows machine: iOS needs a Mac. */
  onWindows: boolean;
  /** This computer may only watch: nothing is started from here. */
  viewOnly: boolean;
  /** The person chose `sim` (started first when it was off). */
  onChoose: (sim: SimInfo) => void;
}

type Loaded =
  | { readonly kind: 'loading' }
  | { readonly kind: 'failed'; readonly message: string }
  | { readonly kind: 'listed'; readonly listing: SimListing };

const POWER_TEXT: Readonly<Record<SimInfo['power'], string>> = {
  off: 'Off',
  booting: 'Starting',
  on: 'On',
  shutting_down: 'Shutting down',
};

export function SimPicker({ projectRoot, request, onWindows, viewOnly, onChoose }: SimPickerProps) {
  const [loaded, setLoaded] = useState<Loaded>({ kind: 'loading' });
  const [starting, setStarting] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  /** Bumped by Refresh and Try Again: lists again. */
  const [generation, setGeneration] = useState(0);
  const load = () => {
    setLoaded({ kind: 'loading' });
    setGeneration((value) => value + 1);
  };

  useEffect(() => {
    let cancelled = false;
    listSims(request, projectRoot).then(
      (listing) => {
        if (!cancelled) setLoaded({ kind: 'listed', listing });
      },
      (error: unknown) => {
        if (!cancelled) setLoaded({ kind: 'failed', message: errorText(error) });
      },
    );
    return () => {
      cancelled = true;
    };
  }, [projectRoot, request, generation]);

  const choose = (sim: SimInfo) => {
    if (sim.power !== 'off' || viewOnly) {
      onChoose(sim);
      return;
    }
    setStarting(sim.sim_id);
    setProblem(null);
    openSim(request, projectRoot, sim.sim_id).then(
      (started) => {
        setStarting(null);
        onChoose(started);
      },
      (error: unknown) => {
        setStarting(null);
        setProblem(errorText(error));
      },
    );
  };

  if (loaded.kind === 'loading') {
    return (
      <div className="sim-picker" data-testid="sim-picker">
        <div className="browser-overlay">
          <span className="browser-spinner" aria-hidden="true" />
          <span className="browser-overlay-text">Looking for simulators…</span>
        </div>
      </div>
    );
  }
  if (loaded.kind === 'failed') {
    return (
      <div className="sim-picker" data-testid="sim-picker">
        <div className="browser-overlay browser-message" role="alert">
          <Icon name="iphone" size={28} className="browser-message-icon" />
          <span className="browser-overlay-text">{loaded.message}</span>
          <button type="button" className="browser-message-button" onClick={load}>
            Try Again
          </button>
        </div>
      </div>
    );
  }
  const sims = sortSims(loaded.listing.sims);
  const notes = supportNotes(loaded.listing.support, onWindows);
  return (
    <div className="sim-picker" data-testid="sim-picker">
      <div className="sim-picker-header">
        <span className="sim-picker-title">Choose a simulator</span>
        <button
          type="button"
          className="browser-toolbar-button"
          aria-label="Refresh"
          title="Refresh"
          onClick={load}
        >
          <Icon name="arrow.clockwise" size={14} />
        </button>
      </div>
      {sims.length === 0 ? (
        <p className="sim-picker-empty">No simulators on the project&apos;s machine.</p>
      ) : (
        <ul className="sim-picker-list" aria-label="Simulators">
          {sims.map((sim) => (
            <li key={sim.sim_id}>
              <button
                type="button"
                className="sim-picker-row"
                disabled={starting !== null}
                onClick={() => {
                  choose(sim);
                }}
              >
                <Icon name="iphone" size={16} />
                <span className="sim-picker-name">{sim.name}</span>
                <span className="sim-picker-detail">{simSubtitle(sim)}</span>
                <span className="sim-picker-power" data-power={sim.power}>
                  {starting === sim.sim_id ? 'Starting…' : POWER_TEXT[sim.power]}
                </span>
              </button>
            </li>
          ))}
        </ul>
      )}
      {problem !== null && (
        <p className="sim-picker-problem" role="alert">
          {problem}
        </p>
      )}
      {notes.map((note) => (
        <p key={note} className="sim-picker-note">
          {note}
        </p>
      ))}
    </div>
  );
}
