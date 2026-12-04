// A viewer's absolute path is meaningful only on the source machine.
export const filePathDragType = 'application/x-purepoint-file-path';

export function filePathDrag(path: string, host: string) {
  return {
    draggable: true,
    onDragStart: (event: { dataTransfer: DataTransfer; stopPropagation(): void }) => {
      event.stopPropagation();
      event.dataTransfer.effectAllowed = 'copy';
      event.dataTransfer.setData(filePathDragType, JSON.stringify({ path, host }));
    },
  };
}

export function readFilePathDrag(data: DataTransfer): { path: string; host: string } | null {
  try {
    const value: unknown = JSON.parse(data.getData(filePathDragType));
    if (
      typeof value === 'object' &&
      value !== null &&
      'host' in value &&
      typeof value.host === 'string' &&
      'path' in value &&
      typeof value.path === 'string' &&
      /^(?:[a-z]:[\\/]|[\\/])/i.test(value.path)
    )
      return { host: value.host, path: value.path };
  } catch {
    return null;
  }
  return null;
}
