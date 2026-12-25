import qrcode from 'qrcode-generator';

/** Light modules around the code. Without them scanners do not find it. */
const QUIET = 4;

export interface QrCode {
  /** Modules on each side, with the quiet zone. */
  size: number;
  /** The dark modules as an SVG path. */
  path: string;
}

/** A code as large as `text` needs. Links are plain ASCII, so bytes are safe. */
export function qrCode(text: string): QrCode {
  // On a screen nothing gets dirty, so the lowest correction gives larger modules.
  const code = qrcode(0, 'L');
  code.addData(text, 'Byte');
  code.make();
  const count = code.getModuleCount();
  let path = '';
  for (let row = 0; row < count; row += 1) {
    for (let start = 0; start < count; start += 1) {
      if (!code.isDark(row, start)) continue;
      let end = start + 1;
      while (end < count && code.isDark(row, end)) end += 1;
      path += `M${start + QUIET} ${row + QUIET}h${end - start}v1H${start + QUIET}z`;
      start = end;
    }
  }
  return { size: count + 2 * QUIET, path };
}
