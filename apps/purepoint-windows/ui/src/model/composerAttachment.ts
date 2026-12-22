// A composer attachment and its byte helpers, shared by the agent chat composer, the attachment
// import and upload services, and the Point Guard composer. Attachment bytes are base64 (`data`),
// the same text Swift's `Data` encodes to in JSON, so an attachment round-trips through the
// recovery files unchanged.

export interface ComposerAttachment {
  readonly id: string;
  readonly name: string;
  readonly mimeType: string;
  /** The prepared bytes, base64. */
  readonly data: string;
}

export const COMPOSER_LIMIT_COUNT = 4;
export const COMPOSER_LIMIT_BYTES = 512 * 1024;
export const MESSAGE_LIMIT_BYTES = 65536;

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

/** The decoded size of a base64 string. */
export function base64Bytes(data: string): number {
  const length = data.replace(/=+$/, '').length;
  return Math.floor((length * 3) / 4);
}

export function attachmentBytes(files: readonly ComposerAttachment[]): number {
  return files.reduce((sum, file) => sum + base64Bytes(file.data), 0);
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

export const utf8Bytes = (text: string): number => new TextEncoder().encode(text).length;

/** The user-perceived characters (Swift `Character`s) of `text`. */
export function characters(text: string): string[] {
  const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
  return Array.from(segmenter.segment(text), (s) => s.segment);
}

/** The first `count` characters, as Swift's `String.prefix`. */
export function prefixCharacters(text: string, count: number): string {
  // A character is at least one UTF-16 unit, so a short text is already within the prefix.
  if (text.length <= count) return text;
  return characters(text).slice(0, count).join('');
}
