// Which machine sheet is up (WIN-8.14): Add Machine (Swift `SidebarFooter.showAddMachine`), the
// remote folder picker a machine row's add button opens, and a machine's connection log (MACH-018).
import { create } from 'zustand';

interface MachineSheetsState {
  readonly addMachine: boolean;
  /** The machine whose folders the picker browses; null while it is closed. */
  readonly folderPickerMachineId: string | null;
  /** The machine whose connection log is open; null while it is closed. */
  readonly connectionLogMachineId: string | null;
  showAddMachine(show: boolean): void;
  openFolderPicker(machineId: string | null): void;
  openConnectionLog(machineId: string | null): void;
}

export const useMachineSheets = create<MachineSheetsState>()((set) => ({
  addMachine: false,
  folderPickerMachineId: null,
  connectionLogMachineId: null,
  showAddMachine: (show) => {
    set({ addMachine: show });
  },
  openFolderPicker: (machineId) => {
    set({ folderPickerMachineId: machineId });
  },
  openConnectionLog: (machineId) => {
    set({ connectionLogMachineId: machineId });
  },
}));
