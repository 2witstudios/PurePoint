// The refusals lately shown, by the line each reads as, so a toast showing one can offer Grant…
// (ruling 17): a refusal reaches the toast as text. macOS: `MeshRefusals` in MeshMachines.swift.

export interface RecordedRefusal {
  readonly line: string;
  readonly code: string;
  readonly detail: unknown;
}

const CAPACITY = 16;
let recent: RecordedRefusal[] = [];

export function recordMeshRefusal(refusal: RecordedRefusal): void {
  recent = [...recent.filter((entry) => entry.line !== refusal.line), refusal].slice(-CAPACITY);
}

/** The latest refusal whose line `message` shows, alone or inside a longer message. */
export function findMeshRefusal(message: string): RecordedRefusal | null {
  for (let index = recent.length - 1; index >= 0; index -= 1) {
    const entry = recent[index];
    if (entry !== undefined && message.includes(entry.line)) return entry;
  }
  return null;
}

export function resetMeshRefusalsForTesting(): void {
  recent = [];
}
