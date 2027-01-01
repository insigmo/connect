// Pictures that are made smaller before they leave the device.

import { BackendError } from './backend/types';

/** As much as the Rust side allows. */
const MAX_BYTES = 48 * 1024;
const SIDE = 256;

/** No side of a photo that is made smaller is longer than this. */
const LONGEST = 2048;
/** A picture that is no photo and is smaller than this stays as it is. */
const WORTH_IT = 300 * 1024;

export const isJpeg = (name: string) => /\.jpe?g$/i.test(name);

/**
 * Whether a file is worth making smaller. A photo always is, because it may
 * tell where it was taken. A GIF or WebP may move, and a copy would not.
 */
export const isShrinkable = ({ name, size }: { name: string; size: number }) =>
  // A sticker stays what it is.
  !name.startsWith('sticker-') &&
  (isJpeg(name) || (/\.png$/i.test(name) && size > WORTH_IT));

/** A JPEG of a picture that is no longer than `LONGEST`. Nothing if it cannot be read. */
export async function lighter(content: Blob): Promise<Uint8Array<ArrayBuffer> | null> {
  const picture = await createImageBitmap(content).catch(() => null);
  if (!picture) return null;
  const scale = Math.min(1, LONGEST / Math.max(picture.width, picture.height));
  const canvas = document.createElement('canvas');
  canvas.width = Math.max(1, Math.round(picture.width * scale));
  canvas.height = Math.max(1, Math.round(picture.height * scale));
  const context = canvas.getContext('2d');
  if (!context) return null;
  context.fillStyle = '#fff';
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.drawImage(picture, 0, 0, canvas.width, canvas.height);
  picture.close();
  const jpeg = await new Promise<Blob | null>((done) => canvas.toBlob(done, 'image/jpeg', 0.85));
  return jpeg && new Uint8Array(await jpeg.arrayBuffer());
}

/**
 * The middle of the picture as a small square JPEG. Nothing else of the file
 * comes along: not where it was taken, and not when.
 */
export async function shrunk(file: Blob): Promise<Uint8Array> {
  const picture = await createImageBitmap(file).catch(() => null);
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = SIDE;
  const context = picture && canvas.getContext('2d');
  if (picture && context) {
    const side = Math.min(picture.width, picture.height);
    // What was transparent is white, not black.
    context.fillStyle = '#fff';
    context.fillRect(0, 0, SIDE, SIDE);
    const left = (picture.width - side) / 2;
    const top = (picture.height - side) / 2;
    context.drawImage(picture, left, top, side, side, 0, 0, SIDE, SIDE);
    picture.close();
    for (const quality of [0.85, 0.6, 0.4]) {
      const jpeg = await new Promise<Blob | null>((done) => canvas.toBlob(done, 'image/jpeg', quality));
      if (jpeg && jpeg.size <= MAX_BYTES) return new Uint8Array(await jpeg.arrayBuffer());
    }
  }
  throw new BackendError('invalidPhoto');
}
