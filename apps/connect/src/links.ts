export type Piece =
  | { kind: 'text'; text: string }
  | { kind: 'web' | 'invite'; text: string; url: string }
  | { kind: 'code'; text: string; isBlock: boolean }
  | { kind: 'bold' | 'italic'; pieces: Piece[] };

// What a message may contain besides words. The one that begins first wins, so
// that `__` in an address or in code stays as it is. Bold and italic end on the
// line on which they begin, which also bounds the search for their end.
const SPECIAL = new RegExp(
  [
    // A block of code.
    /```\n?([\s\S]+?)\n?```/.source,
    // Code within a line.
    /`([^`\n]+)`/.source,
    /((?:https?:\/\/|connect:\/\/invite\/)[^\s<>"'`\u200b]+)/.source,
    // **bold**
    /\*\*(?=\S)([^\n]{0,1000}?\S)\*\*/.source,
    // __italic__, but not the middle of a_name__like__this.
    /(?<![\p{L}\p{N}_])__(?=\S)([^\n]{0,1000}?[^\s_])__(?![\p{L}\p{N}_])/u.source,
  ].join('|'),
  'giu',
);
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

const escape = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** Splits a text at the words that begin with one of those in `query`, as the search finds them. */
export function marked(text: string, query: string): { text: string; isMarked: boolean }[] {
  const words = query.split(/[^\p{L}\p{N}]+/u).filter(Boolean).map(escape);
  if (words.length === 0) return [{ text, isMarked: false }];
  const parts = text.split(new RegExp(`(?<![\\p{L}\\p{N}])(${words.join('|')})`, 'giu'));
  // The words that were found stand at every second place.
  return parts.map((part, index) => ({ text: part, isMarked: index % 2 === 1 })).filter((part) => part.text);
}

/** Splits a message into text, links and styled parts. Nothing here becomes HTML. */
export function split(text: string): Piece[] {
  const pieces: Piece[] = [];
  let end = 0;
  /** Adds a part that stands at `start`, after the words before it. */
  const add = (start: number, length: number, piece: Piece) => {
    if (start > end) pieces.push({ kind: 'text', text: text.slice(end, start) });
    pieces.push(piece);
    end = start + length;
  };
  for (const match of text.matchAll(SPECIAL)) {
    const [whole, block, code, address, bold, italic] = match;
    if (address !== undefined) {
      const link = trim(address);
      const isInvite = link.toLowerCase().startsWith('connect:');
      const url = isInvite ? link : webAddress(link);
      if (url !== null) add(match.index, link.length, { kind: isInvite ? 'invite' : 'web', text: link, url });
    } else if (block !== undefined || code !== undefined) {
      add(match.index, whole.length, { kind: 'code', text: (block ?? code)!, isBlock: block !== undefined });
    } else {
      const kind = bold !== undefined ? 'bold' : 'italic';
      add(match.index, whole.length, { kind, pieces: split((bold ?? italic)!) });
    }
  }
  if (end < text.length) pieces.push({ kind: 'text', text: text.slice(end) });
  return pieces;
}

const words = (pieces: Piece[]): string =>
  pieces.map((piece) => ('pieces' in piece ? words(piece.pieces) : piece.text)).join('');

/** The text without the signs of its style, for a line that shows no styles. */
export const unstyled = (text: string) => words(split(text));
