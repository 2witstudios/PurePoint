// The banners across the top of the window (ContentView's `DaemonErrorBanner` overlay): the
// daemon error AppState holds, and the installer's failure (`installer-state`, WIN-10.1).
import { useState } from 'react';
import { useStore } from 'zustand';
import { create } from 'zustand';
import { meshIsAdmin, refusalMessage, rosterName } from '../../model/meshMachines.ts';
import {
  MESH_ADMIN_TEXTS,
  type MeshGrantDraft,
  meshGrantDraft,
  meshGrantDraftTexts,
} from '../../model/meshGrants.ts';
import { findMeshRefusal } from '../../model/meshRefusals.ts';
import { type MeshFollower, sharedMeshFollower } from '../../services/meshStream.ts';
import { SidebarConfirmationDialog } from '../sidebar/SidebarOutlineViewController.tsx';
import {
  installerBannerMessage,
  installerRun,
  type InstallerState,
} from '../../services/installer.ts';
import { useAppState } from './appContext.ts';
import { DaemonErrorBanner } from './DaemonErrorBanner.tsx';

export interface InstallerBannerState {
  readonly installer: InstallerState;
  /** The user closed the banner for the current failure; a new state shows it again. */
  readonly dismissed: boolean;
  setInstaller(state: InstallerState): void;
  dismiss(): void;
}

export function createInstallerBannerStore() {
  return create<InstallerBannerState>()((set) => ({
    installer: { state: 'idle' },
    dismissed: false,
    setInstaller: (installer) => {
      set({ installer, dismissed: false });
    },
    dismiss: () => {
      set({ dismissed: true });
    },
  }));
}

export const useInstallerBannerStore = createInstallerBannerStore();

function errorText(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === 'object' && error !== null && 'message' in error) {
    return String(error.message);
  }
  return String(error);
}

/** Runs the installer again; its outcome replaces the banner. */
export function retryInstall(store = useInstallerBannerStore): void {
  store.getState().setInstaller({ state: 'running' });
  installerRun()
    .then((state) => {
      store.getState().setInstaller(state);
    })
    .catch((error: unknown) => {
      store.getState().setInstaller({ state: 'failed', message: errorText(error), report: null });
    });
}

export function ShellBanners({
  installerStore = useInstallerBannerStore,
  mesh = sharedMeshFollower(),
  inert = false,
}: {
  readonly installerStore?: typeof useInstallerBannerStore;
  /** This computer's mesh: the roster and admin requests behind a toast's Grant… (ruling 17). */
  readonly mesh?: Pick<MeshFollower, 'store' | 'adminRequests'>;
  /** A dialog covers the window: the banners take no clicks or focus. */
  readonly inert?: boolean;
}) {
  const app = useAppState();
  const toast = useStore(app.store, (state) => state.toast);
  const roster = useStore(mesh.store, (state) => state.roster);
  // Grant… on a refusal (ruling 17): the drafted grant waiting for the admin's confirmation.
  const [drafting, setDrafting] = useState<MeshGrantDraft | null>(null);
  const refusal = toast === null || !meshIsAdmin(roster) ? null : findMeshRefusal(toast);
  const draft =
    refusal === null
      ? null
      : meshGrantDraft(refusal.code, refusal.detail, roster?.thisMember ?? null);
  const draftWords =
    drafting === null
      ? null
      : meshGrantDraftTexts(drafting, rosterName(roster, drafting.grant.to) ?? drafting.grant.to);
  const daemonError = useStore(app.store, (state) => state.daemonError);
  const installer = useStore(installerStore, (state) => state.installer);
  const installerDismissed = useStore(installerStore, (state) => state.dismissed);
  const installerMessage = installerDismissed ? null : installerBannerMessage(installer);

  if (daemonError === null && installerMessage === null && toast === null && drafting === null) {
    return null;
  }
  return (
    <div className="shell-banners" inert={inert}>
      {toast !== null && (
        <div className="shell-toast" role="status">
          <button
            type="button"
            onClick={() => {
              app.dismissToast();
            }}
          >
            {toast}
          </button>
          {draft !== null && (
            <button
              type="button"
              className="shell-toast-grant"
              onClick={() => {
                app.dismissToast();
                setDrafting(draft);
              }}
            >
              {MESH_ADMIN_TEXTS.grant}
            </button>
          )}
        </div>
      )}
      {drafting !== null && draftWords !== null && (
        <SidebarConfirmationDialog
          confirmation={{
            title: draftWords.title,
            message: draftWords.message,
            confirmTitle: draftWords.confirm,
          }}
          onConfirm={() => {
            const signing = drafting;
            setDrafting(null);
            void mesh.adminRequests([signing.request]).then((failure) => {
              if (failure !== null) {
                app.showError(refusalMessage(failure, null, mesh.store.getState().roster));
              }
            });
          }}
          onCancel={() => {
            setDrafting(null);
          }}
        />
      )}
      {installerMessage !== null && (
        <DaemonErrorBanner
          message={`Couldn't install the command-line tools: ${installerMessage}`}
          action={{
            label: 'Retry',
            onClick: () => {
              retryInstall(installerStore);
            },
          }}
          onDismiss={() => {
            installerStore.getState().dismiss();
          }}
        />
      )}
      {daemonError !== null && (
        <DaemonErrorBanner
          message={daemonError}
          onDismiss={() => {
            app.setDaemonError(null);
          }}
        />
      )}
    </div>
  );
}
