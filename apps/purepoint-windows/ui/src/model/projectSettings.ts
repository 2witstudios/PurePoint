// The hub-side project settings (MESH-PROJ.6): one document per mesh, kept by the hub and cached
// by every computer, which serves it over `SubscribeMesh` (the snapshot's `project_settings`, then
// a `project_settings` frame with the whole document on each change). Outside a mesh, or with no
// hub, this computer's daemon keeps its own. The client keeps none of it: a change goes to the
// local daemon (`project_settings_update`), which forwards it to the hub. Swift: `ProjectSettings`.

import type { ProjectSettings, ProjectSettingsChange } from '../protocol';
import { LOCAL_LOCATION_KEY } from './locationPicker.ts';

export type { ProjectSettings, ProjectSettingsChange };

export const EMPTY_PROJECT_SETTINGS: ProjectSettings = { version: 0, order: [], projects: {} };

function settingsFrom(value: unknown): ProjectSettings | undefined {
  if (typeof value !== 'object' || value === null) return undefined;
  const raw = value as Record<string, unknown>;
  if (typeof raw.version !== 'number') return undefined;
  const order = Array.isArray(raw.order)
    ? raw.order.filter((id): id is string => typeof id === 'string')
    : [];
  const projects: Record<string, { last_location?: string }> = {};
  if (typeof raw.projects === 'object' && raw.projects !== null) {
    for (const [id, entry] of Object.entries(raw.projects as Record<string, unknown>)) {
      const location =
        typeof entry === 'object' && entry !== null
          ? (entry as { last_location?: unknown }).last_location
          : undefined;
      projects[id] = typeof location === 'string' ? { last_location: location } : {};
    }
  }
  return { version: raw.version, order, projects };
}

/**
 * The document a `SubscribeMesh` frame carries (the stream is its only source): a snapshot's
 * `project_settings` or a `project_settings` frame's; undefined for any other frame, or a snapshot
 * without one, which keeps the document shown.
 */
export function projectSettingsFromFrame(frame: unknown): ProjectSettings | undefined {
  if (typeof frame !== 'object' || frame === null) return undefined;
  const raw = frame as { type?: unknown; project_settings?: unknown; settings?: unknown };
  if (raw.type === 'snapshot') return settingsFrom(raw.project_settings);
  if (raw.type === 'project_settings') return settingsFrom(raw.settings);
  return undefined;
}

/** The document with `change` made, as the daemon will answer it (shown until it does). */
export function applyProjectSettingsChange(
  settings: ProjectSettings,
  change: ProjectSettingsChange,
): ProjectSettings {
  if (change.kind === 'order') return { ...settings, order: [...change.order] };
  const projects = { ...settings.projects };
  projects[change.project_id] =
    change.location === undefined ? {} : { last_location: change.location };
  return { ...settings, projects };
}

/** A project's last location as stored, or null when none was chosen. */
export function storedLastLocation(settings: ProjectSettings, projectId: string): string | null {
  return settings.projects[projectId]?.last_location ?? null;
}

/**
 * The value a picker location (`locationKey`: `local`, a mesh member ID, or an SSH machine's ID)
 * is stored as, so every client of the mesh reads it the same way: this computer is its member ID
 * in a mesh (`local` outside one); the others are stored as they are.
 */
export function storedLocation(locationKey: string, thisMember: string | null): string {
  return locationKey === LOCAL_LOCATION_KEY ? (thisMember ?? LOCAL_LOCATION_KEY) : locationKey;
}

/** The picker's location for a stored value: this computer's member ID is Local here. */
export function pickerLocation(stored: string | null, thisMember: string | null): string | null {
  if (stored === null) return null;
  return thisMember !== null && stored.toLowerCase() === thisMember.toLowerCase()
    ? LOCAL_LOCATION_KEY
    : stored;
}
