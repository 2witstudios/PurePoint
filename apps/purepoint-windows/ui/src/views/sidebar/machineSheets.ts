// Which machine sheet is up (WIN-8.14): Add Machine, the remote folder picker a machine row's add
// button opens, a machine's connection log (MACH-018) and Publish… on a checkout with no remote
// (MESH-PROJ.3) and Open at <computer>… on a project row (MESH-PROJ.4). The sidebar footer's add button opens
// Add device (Swift `SidebarFooter.showAddDevice`, LANP-12), which offers Add Machine as its
// Computer over SSH choice.
import { create } from 'zustand';

interface MachineSheetsState {
  readonly addMachine: boolean;
  /** Add device, on pairing a phone or tablet. */
  readonly addDevice: boolean;
  /** The machine whose folders the picker browses; null while it is closed. */
  readonly folderPickerMachineId: string | null;
  readonly folderPickerHomeScope: string | null;
  /** The machine whose connection log is open; null while it is closed. */
  readonly connectionLogMachineId: string | null;
  /** The checkout (`ProjectKey` id) the Publish sheet adds a remote to; null while it is closed. */
  readonly publishProjectId: string | null;
  /** The project and computer the Open at dialog clones onto; null while it is closed. */
  readonly openAt: OpenAtSheetTarget | null;
  showAddMachine(show: boolean): void;
  showAddDevice(show: boolean): void;
  openFolderPicker(machineId: string | null, homeScope?: string): void;
  openConnectionLog(machineId: string | null): void;
  openPublishProject(projectId: string | null): void;
  openOpenAt(target: OpenAtSheetTarget | null): void;
}

/** A project (by group ID) and the computer to open it at (null: this PC). */
export interface OpenAtSheetTarget {
  readonly groupId: string;
  readonly machineId: string | null;
}

export const useMachineSheets = create<MachineSheetsState>()((set) => ({
  addMachine: false,
  addDevice: false,
  folderPickerMachineId: null,
  folderPickerHomeScope: null,
  connectionLogMachineId: null,
  publishProjectId: null,
  openAt: null,
  showAddMachine: (show) => {
    set({ addMachine: show });
  },
  showAddDevice: (show) => {
    set({ addDevice: show });
  },
  openFolderPicker: (machineId, homeScope) => {
    set({ folderPickerMachineId: machineId, folderPickerHomeScope: homeScope ?? null });
  },
  openConnectionLog: (machineId) => {
    set({ connectionLogMachineId: machineId });
  },
  openPublishProject: (projectId) => {
    set({ publishProjectId: projectId });
  },
  openOpenAt: (target) => {
    set({ openAt: target });
  },
}));
