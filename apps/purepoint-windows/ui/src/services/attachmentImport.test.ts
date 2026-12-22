// PiAttachmentImport (WIN-9.7): the size limits for picked, dropped and pasted images. The
// image encoder is scripted; the WebView's canvas pipeline is not available under jsdom.
import { describe, expect, it, vi } from 'vitest';
import { base64ToBytes } from '../model/composerAttachment.ts';
import { IMAGE_LIMIT, importImage, type ImagePreparer } from './attachmentImport';

/** An encoder whose JPEG size at each (dimension, quality) step comes from `sizes`. */
function scripted(sizes: number[], calls: [number, number][] = []): ImagePreparer {
  return () =>
    Promise.resolve({
      jpeg: (dimension: number, quality: number) => {
        calls.push([dimension, quality]);
        const size = sizes.shift() ?? IMAGE_LIMIT + 1;
        return Promise.resolve(new Blob([new Uint8Array(size).fill(0xff)], { type: 'image/jpeg' }));
      },
      close: () => {},
    });
}

const uuid = () => 'id-1';

describe('importImage', () => {
  it('given an image over 20 MB should refuse it without opening it', async () => {
    const prepare = vi.fn<ImagePreparer>();
    const big = { size: 20 * 1024 * 1024 + 1 } as Blob;
    await expect(importImage(big, 'big.png', prepare)).rejects.toThrow(
      'Choose an image smaller than 20 MB.',
    );
    expect(prepare).not.toHaveBeenCalled();
  });

  it('given an image should step down size and quality until it fits 256 KiB', async () => {
    const calls: [number, number][] = [];
    const image = new File([new Uint8Array(10)], 'photo.heic', { type: '' });
    const attachment = await importImage(
      image,
      'photo.heic',
      scripted([IMAGE_LIMIT + 1, IMAGE_LIMIT + 1, IMAGE_LIMIT + 1, IMAGE_LIMIT], calls),
      uuid,
    );
    expect(calls).toEqual([
      [1600, 0.8],
      [1600, 0.6],
      [1600, 0.4],
      [1200, 0.8],
    ]);
    expect(attachment.mimeType).toBe('image/jpeg');
    expect(base64ToBytes(attachment.data)).toHaveLength(IMAGE_LIMIT);
  });

  it('given an image that never fits or cannot be opened should explain', async () => {
    const image = new File([new Uint8Array(10)], 'a.png', { type: 'image/png' });
    await expect(importImage(image, 'a.png', scripted([]))).rejects.toThrow(
      'This image could not be prepared. Choose a smaller image.',
    );
    await expect(importImage(image, 'a.png', () => Promise.resolve(null))).rejects.toThrow(
      'This image could not be opened.',
    );
  });
});
