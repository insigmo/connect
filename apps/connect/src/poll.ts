// A poll is an ordinary message: a line with the question, then one line for each
// option, each with its number. A vote is the reaction with that number. So polls
// are signed and encrypted like everything else that is written, and an app that
// does not know them shows the text and can still answer.

import { plain } from './format';

export const MARK = '📊 ';
/** The reaction that votes for an option is its number. */
export const DIGITS = ['1️⃣', '2️⃣', '3️⃣', '4️⃣', '5️⃣', '6️⃣', '7️⃣', '8️⃣', '9️⃣'];
export const MAX_OPTIONS = DIGITS.length;
export const QUESTION_LENGTH = 200;
export const OPTION_LENGTH = 100;

export interface Poll {
  question: string;
  options: string[];
}

const oneLine = (text: string) => plain(text).trim();

/** The text of a poll, or nothing without a question and two options. */
export function composePoll(question: string, options: string[]): string | null {
  const asked = oneLine(question);
  const named = options.map(oneLine).filter(Boolean).slice(0, MAX_OPTIONS);
  if (!asked || named.length < 2) return null;
  return [MARK + asked, ...named.map((option, index) => `${DIGITS[index]} ${option}`)].join('\n');
}

export function readPoll(text: string): Poll | null {
  if (!text.startsWith(MARK)) return null;
  const [first, ...lines] = text.split('\n');
  const question = first!.slice(MARK.length).trim();
  if (!question || lines.length < 2 || lines.length > MAX_OPTIONS) return null;
  const options: string[] = [];
  for (const [index, line] of lines.entries()) {
    const start = `${DIGITS[index]} `;
    const option = line.startsWith(start) ? line.slice(start.length).trim() : '';
    if (!option) return null;
    options.push(option);
  }
  return { question, options };
}

/** What stands for a message in a line of its own: of a poll only its question. */
export const summary = (text: string) => (readPoll(text) ? text.split('\n')[0]! : text);
