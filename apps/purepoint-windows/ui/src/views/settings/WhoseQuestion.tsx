// "Which of these are yours?" (HAND-5.15): after an update, a PC whose mesh has phones or machines,
// none of them confirmed, asks once by itself, in the words of Settings › Machines & devices.
// "Later" is for good; Settings keeps the list. Swift's counterpart is WhoseQuestion.swift.
import { useState } from 'react';
import { useStore } from 'zustand';
import { PAGE_WORDS } from '../../model/machinesPage.ts';
import { unconfirmedMembers } from '../../model/meshMachines.ts';
import type { AppState } from '../../state/appState.ts';
import { ModalSheet } from '../shell/ModalSheet.tsx';
import { ConfirmMembers, saysWhose } from './ConfirmMembers.tsx';

export function WhoseQuestion({ app }: { app: Pick<AppState, 'mesh' | 'meshStore'> }) {
  const roster = useStore(app.meshStore, (state) => state.roster);
  // Once it is up it stays, also after the first is confirmed.
  const [is, setIs] = useState<'waiting' | 'up' | 'over'>('waiting');
  if (is === 'waiting' && roster?.askWhose === true) setIs('up');
  if (is !== 'up' || roster === null) return null;
  const left = unconfirmedMembers(roster);
  const over = () => {
    setIs('over');
    if (roster.askWhose) void app.mesh.askedWhose();
  };
  if (left.length === 0) {
    setIs('over');
    return null;
  }
  return (
    <ModalSheet
      title={PAGE_WORDS.whoseTitle}
      doneTitle={roster.askWhose ? PAGE_WORDS.whoseLater : PAGE_WORDS.whoseDone}
      closesOutside={false}
      onDone={over}
      width={520}
      testId="whose-question"
    >
      <ConfirmMembers roster={roster} whose={saysWhose(app.mesh)} />
      <p className="machines-text">{PAGE_WORDS.whoseLaterText}</p>
    </ModalSheet>
  );
}
