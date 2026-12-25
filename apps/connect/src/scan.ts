import jsQR from 'jsqr';

/** Between two looks at the camera's picture. */
const PAUSE_MS = 150;
/** Enough for the largest invite, and quick to search. */
const LONGEST_SIDE = 960;

/** Some webviews have no access to cameras, for example the one on Linux. */
export const canScan = () => typeof navigator.mediaDevices?.getUserMedia === 'function';

/** Whether the user, or the system for them, does not let the app use the camera. */
export const isRefusal = (failure: unknown) => failure instanceof DOMException && failure.name === 'NotAllowedError';

/** The text of a QR code in a picture. */
export const decode = (image: { data: Uint8ClampedArray; width: number; height: number }): string | null =>
  jsQR(image.data, image.width, image.height)?.data || null;

const pause = () => new Promise((resolve) => setTimeout(resolve, PAUSE_MS));

/**
 * Shows the camera in `video` until it sees a QR code. The pictures stay on this
 * device. Fails if there is no camera, the user refuses it, or `signal` stops it.
 */
export async function scan(video: HTMLVideoElement, signal: AbortSignal): Promise<string> {
  const stream = await navigator.mediaDevices.getUserMedia({ video: { facingMode: 'environment' }, audio: false });
  try {
    signal.throwIfAborted();
    video.srcObject = stream;
    await video.play();
    const canvas = document.createElement('canvas');
    const context = canvas.getContext('2d', { willReadFrequently: true });
    if (!context) throw new Error('no canvas');
    for (;;) {
      signal.throwIfAborted();
      const { videoWidth, videoHeight } = video;
      if (videoWidth > 0) {
        const scale = Math.min(1, LONGEST_SIDE / Math.max(videoWidth, videoHeight));
        canvas.width = Math.round(videoWidth * scale);
        canvas.height = Math.round(videoHeight * scale);
        context.drawImage(video, 0, 0, canvas.width, canvas.height);
        const text = decode(context.getImageData(0, 0, canvas.width, canvas.height));
        if (text) return text;
      }
      await pause();
    }
  } finally {
    for (const track of stream.getTracks()) track.stop();
    video.srcObject = null;
  }
}
