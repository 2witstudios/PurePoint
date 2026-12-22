// Port of the image half of apps/purepoint-macos/purepoint-macos/Services/PiAttachmentImport.swift
// (WIN-9.7): prepares a picked, dropped or pasted image for the agent chat composer. It is
// re-encoded as JPEG within 256 KiB (longest side 1600, 1200 or 800 px; quality 0.8, 0.6 or 0.4).
//
// Windows: the image pipeline is `createImageBitmap` and a canvas (behind `ImagePreparer`,
// which tests replace).
import {
  bytesToBase64,
  ComposerError,
  type ComposerAttachment,
} from '../model/composerAttachment.ts';

export const FILE_LIMIT = 20 * 1024 * 1024;
export const IMAGE_LIMIT = 256 * 1024;
const DIMENSIONS = [1600, 1200, 800];
const QUALITIES = [0.8, 0.6, 0.4];

/** A decoded image that can be re-encoded as JPEG at a size. */
export interface PreparedImage {
  /** A JPEG whose longest side is at most `maxDimension`, or null when encoding failed. */
  jpeg(maxDimension: number, quality: number): Promise<Blob | null>;
  close(): void;
}

/** Decodes images; null when the data is not an image it can open. */
export type ImagePreparer = (data: Blob) => Promise<PreparedImage | null>;

/** The WebView's decoder and a canvas. EXIF orientation is applied, as the Mac's thumbnail does. */
export const canvasImagePreparer: ImagePreparer = async (data) => {
  let bitmap: ImageBitmap;
  try {
    bitmap = await createImageBitmap(data, { imageOrientation: 'from-image' });
  } catch {
    return null;
  }
  return {
    jpeg: async (maxDimension, quality) => {
      const scale = Math.min(1, maxDimension / Math.max(bitmap.width, bitmap.height));
      const width = Math.max(1, Math.round(bitmap.width * scale));
      const height = Math.max(1, Math.round(bitmap.height * scale));
      const canvas = new OffscreenCanvas(width, height);
      const context = canvas.getContext('2d');
      if (context === null) return null;
      // JPEG has no alpha: flatten transparent images onto white.
      context.fillStyle = '#fff';
      context.fillRect(0, 0, width, height);
      context.drawImage(bitmap, 0, 0, width, height);
      try {
        return await canvas.convertToBlob({ type: 'image/jpeg', quality });
      } catch {
        return null;
      }
    },
    close: () => {
      bitmap.close();
    },
  };
};

const IMAGE_NAME = /\.(png|jpe?g|gif|webp|bmp|heic|heif|tiff?|avif)$/i;

export function isImageFile(file: { name: string; type: string }): boolean {
  return file.type.startsWith('image/') || (file.type === '' && IMAGE_NAME.test(file.name));
}

/** Re-encode an image as a JPEG composer attachment within 256 KiB. */
export async function importImage(
  data: Blob,
  name: string,
  prepare: ImagePreparer = canvasImagePreparer,
  uuid: () => string = () => crypto.randomUUID(),
): Promise<ComposerAttachment> {
  if (data.size > FILE_LIMIT) throw new ComposerError('Choose an image smaller than 20 MB.');
  const image = await prepare(data);
  if (image === null) throw new ComposerError('This image could not be opened.');
  try {
    for (const dimension of DIMENSIONS) {
      for (const quality of QUALITIES) {
        const jpeg = await image.jpeg(dimension, quality);
        if (jpeg === null) throw new ComposerError('This image could not be prepared.');
        if (jpeg.size <= IMAGE_LIMIT) {
          const bytes = new Uint8Array(await jpeg.arrayBuffer());
          return { id: uuid(), name, mimeType: 'image/jpeg', data: bytesToBase64(bytes) };
        }
      }
    }
  } finally {
    image.close();
  }
  throw new ComposerError('This image could not be prepared. Choose a smaller image.');
}
