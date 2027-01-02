// A poll in a conversation, and the dialog that makes one. See `../poll`.

import { useState } from 'preact/hooks';
import type { Message } from '../backend/types';
import { plain } from '../format';
import { t } from '../i18n';
import { composePoll, DIGITS, MAX_OPTIONS, OPTION_LENGTH, type Poll, QUESTION_LENGTH } from '../poll';
import { useStore } from '../store';
import { authorName, type Talk } from '../talk';
import { Dialog, Icon } from '../ui';

interface PollViewProps {
  poll: Poll;
  message: Message;
  /** Nothing if the user cannot answer here. */
  onVote: ((reaction: string) => void) | undefined;
}

export function PollView({ poll, message, onVote }: PollViewProps) {
  const votes = poll.options.map((_, index) => message.reactions.filter((entry) => entry.reaction === DIGITS[index]));
  const all = votes.reduce((sum, of) => sum + of.length, 0);
  return (
    <div class="poll">
      <p class="asked" dir="auto">
        <Icon name="poll" />
        <strong>{poll.question}</strong>
      </p>
      <ul>
        {poll.options.map((option, index) => {
          const own = votes[index]!;
          const isMine = own.some((entry) => entry.mine);
          const who = own.flatMap((entry) => (entry.mine ? [t.chat.me] : entry.author ? [authorName(entry.author)] : []));
          return (
            <li key={index}>
              <button
                type="button"
                aria-pressed={isMine}
                disabled={!onVote}
                title={who.join(', ') || undefined}
                onClick={() => onVote?.(DIGITS[index]!)}
              >
                <span class="filled" style={{ width: `${all ? (own.length / all) * 100 : 0}%` }} />
                <span class="name" dir="auto">
                  {option}
                </span>
                {isMine && <Icon name="check" />}
                <span class="count">{own.length}</span>
              </button>
            </li>
          );
        })}
      </ul>
      <p class="meta">{t.poll.votes(all)}</p>
    </div>
  );
}

export function PollDialog({ talk, onSent, onClose }: { talk: Talk; onSent: () => void; onClose: () => void }) {
  const store = useStore();
  const [question, setQuestion] = useState('');
  const [options, setOptions] = useState(['', '']);
  const [isSending, setSending] = useState(false);
  const text = composePoll(question, options);
  const send = async () => {
    if (!text || isSending) return;
    setSending(true);
    const isDone = await store.attempt(talk.send({ text, files: [], replyTo: null }));
    setSending(false);
    if (!isDone) return;
    onClose();
    onSent();
  };
  return (
    <Dialog title={t.poll.title} onClose={onClose}>
      <form
        class="new-poll"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
      >
        <label>
          <span>{t.poll.question}</span>
          <input
            type="text"
            class="field"
            maxLength={QUESTION_LENGTH}
            autocomplete="off"
            value={question}
            onInput={(event) => setQuestion(event.currentTarget.value)}
          />
        </label>
        {options.map((option, index) => (
          <input
            key={index}
            type="text"
            class="field"
            maxLength={OPTION_LENGTH}
            autocomplete="off"
            aria-label={t.poll.option(index + 1)}
            placeholder={t.poll.option(index + 1)}
            value={plain(option)}
            onInput={(event) => setOptions(options.map((old, at) => (at === index ? event.currentTarget.value : old)))}
          />
        ))}
        {options.length < MAX_OPTIONS && (
          <button type="button" class="link" onClick={() => setOptions([...options, ''])}>
            {t.poll.more}
          </button>
        )}
        <p class="hint">{t.poll.hint}</p>
        <button type="submit" class="big go" disabled={!text || isSending}>
          {t.poll.send}
        </button>
      </form>
    </Dialog>
  );
}
