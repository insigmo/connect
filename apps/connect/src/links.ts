export type Piece =
  | { kind: 'text'; text: string }
  | { kind: 'web' | 'invite'; text: string; url: string };

const LINK = /(?:https?:\/\/|connect:\/\/invite\/)[^\s<>"'`\u200b]+/giu;
const TRAILING = /[.,;:!?…»”’]+$/u;

const occurrences = (text: string, part: string) => text.split(part).length - 1;

/** Punctuation at the end belongs to the sentence, and so does a bracket that the address did not open. */
function trim(link: string): string {
  for (let text = link; ; ) {
    let next = text.replace(TRAILING, '');
    if (next.endsWith(')') && occurrences(next, ')') > occurrences(next, '(')) next = next.slice(0, -1);
    if (next === text) return text;
    text = next;
  }
}

/** The address as the browser reads it, with a disguised host spelled out. */
export function webAddress(text: string): string | null {
  try {
    const url = new URL(text);
    const isWeb = url.protocol === 'https:' || url.protocol === 'http:';
    // `https://bank.example@evil.example` leads to the second one.
    return isWeb && url.username === '' && url.password === '' ? url.href : null;
  } catch {
    return null;
  }
}

/** Splits a message into text and links. Nothing here becomes HTML. */
export function split(text: string): Piece[] {
  const pieces: Piece[] = [];
  let end = 0;
  for (const match of text.matchAll(LINK)) {
    const link = trim(match[0]);
    const isInvite = link.toLowerCase().startsWith('connect:');
    const url = isInvite ? link : webAddress(link);
    if (url === null) continue;
    if (match.index > end) pieces.push({ kind: 'text', text: text.slice(end, match.index) });
    pieces.push({ kind: isInvite ? 'invite' : 'web', text: link, url });
    end = match.index + link.length;
  }
  if (end < text.length) pieces.push({ kind: 'text', text: text.slice(end) });
  return pieces;
}
