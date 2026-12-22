// A composer attachment and its byte helpers, shared by the agent chat composer and the attachment
// import and upload services.

export interface ComposerAttachment {
  readonly id: string;
  readonly name: string;
  readonly mimeType: string;
  /** The prepared bytes, base64. */
  readonly data: string;
}

export class ComposerError extends Error {}

export function isImage(file: ComposerAttachment): boolean {
  return file.mimeType.startsWith('image/');
}

/**
 * The composer chip's thumbnail: a `data:` URL built from the attachment's base64, since the
 * app CSP's `img-src` allows `data:` but not `blob:`. `null` for files that are not images.
 */
export function attachmentThumbnailSrc(file: ComposerAttachment): string | null {
  return isImage(file) ? `data:${file.mimeType};base64,${file.data}` : null;
}

export function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  for (let i = 0; i < bytes.length; i += 0x8000)
    binary += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(binary);
}

export function base64ToBytes(data: string): Uint8Array {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}
