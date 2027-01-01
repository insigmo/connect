// The picture that somebody shows of themselves, made small before it leaves the device.

import { BackendError } from './backend/types';

/** As much as the Rust side allows. */
const MAX_BYTES = 48 * 1024;
const SIDE = 256;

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
