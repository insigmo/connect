import { useEffect, useState } from 'preact/hooks';
import type { Group, LogEntry, NewRules } from '../backend/types';
import { plain, dateAndTime } from '../format';
import { t } from '../i18n';
import { useStore } from '../store';
import { authorName } from '../talk';
import { Dialog } from '../ui';

const PAUSES = [0, 10, 30, 60, 5 * 60, 60 * 60];
const SIZES = [0, 1, 5, 20, 100, 500];
const MB = 1024 * 1024;

/** What the group asks for, as it is handed back to be changed. */
export const asNew = (group: Group): NewRules => ({ ...group.rules, banned: group.rules.banned.map((one) => one.id) });

/** One line for each rule that there is. */
const summary = ({ rules }: Group): string[] =>
  [
    rules.slowSeconds > 0 && t.rules.slowIs(t.rules.pause(rules.slowSeconds)),
    rules.maxFileBytes > 0 && t.rules.fileIs(t.rules.megabytes(Math.round(rules.maxFileBytes / MB))),
    rules.words.length > 0 && t.rules.wordsAre(rules.words.length),
    rules.channels.length > 0 && t.rules.channelsAre(rules.channels.map(plain).join(', ')),
  ].filter((line): line is string => !!line);

export function RulesBox({ group, canManage }: { group: Group; canManage: boolean }) {
  const [isEditing, setEditing] = useState(false);
  const lines = summary(group);
  return (
    <section class="box">
      <h2>{t.rules.title}</h2>
      {group.rules.welcome && <p class="said">{plain(group.rules.welcome)}</p>}
      {lines.length === 0 ? <p class="hint">{t.rules.none}</p> : lines.map((line) => <p key={line}>{line}</p>)}
      {canManage && (
        <button type="button" class="big quiet" onClick={() => setEditing(true)}>
          {t.rules.edit}
        </button>
      )}
      {isEditing && <RulesDialog group={group} onClose={() => setEditing(false)} />}
    </section>
  );
}

function RulesDialog({ group, onClose }: { group: Group; onClose: () => void }) {
  const store = useStore();
  const [rules, setRules] = useState(() => asNew(group));
  const [words, setWords] = useState(group.rules.words.join('\n'));
  const [channels, setChannels] = useState(group.rules.channels.join('\n'));
  const change = (part: Partial<NewRules>) => setRules((now) => ({ ...now, ...part }));
  const save = async (event: Event) => {
    event.preventDefault();
    const lines = (text: string) => text.split('\n').map((line) => line.trim()).filter(Boolean);
    const changed = { ...rules, words: lines(words), channels: lines(channels) };
    const done = await store.attempt(store.backend.setGroupRules(group.id, changed));
    if (!done) return;
    store.toast(t.rules.saved);
    onClose();
  };
  const banned = group.rules.banned.filter((one) => rules.banned.includes(one.id));
  return (
    <Dialog title={t.rules.title} onClose={onClose}>
      <form class="stack tight" onSubmit={(event) => void save(event)}>
        <label class="stack tight">
          {t.rules.slow}
          <select class="field" value={rules.slowSeconds} onChange={(event) => change({ slowSeconds: Number(event.currentTarget.value) })}>
            {PAUSES.map((seconds) => (
              <option key={seconds} value={seconds}>
                {seconds ? t.rules.pause(seconds) : t.rules.noRule}
              </option>
            ))}
          </select>
        </label>
        <label class="stack tight">
          {t.rules.file}
          <select class="field" value={rules.maxFileBytes / MB} onChange={(event) => change({ maxFileBytes: Number(event.currentTarget.value) * MB })}>
            {SIZES.map((size) => (
              <option key={size} value={size}>
                {size ? t.rules.megabytes(size) : t.rules.noRule}
              </option>
            ))}
          </select>
        </label>
        <label class="stack tight">
          {t.rules.words}
          <textarea class="field" rows={3} value={words} onInput={(event) => setWords(event.currentTarget.value)} />
        </label>
        <label class="stack tight">
          {t.rules.welcome}
          <textarea class="field" rows={3} value={rules.welcome} onInput={(event) => change({ welcome: event.currentTarget.value })} />
        </label>
        <label class="stack tight">
          {t.rules.channels}
          <textarea class="field" rows={3} value={channels} onInput={(event) => setChannels(event.currentTarget.value)} />
        </label>
        {banned.length > 0 && (
          <>
            <h3>{t.rules.banned}</h3>
            <ul class="links">
              {banned.map((one) => (
                <li key={one.id}>
                  <strong>
                    <bdi>{authorName(one)}</bdi>
                  </strong>
                  <button type="button" class="link" onClick={() => change({ banned: rules.banned.filter((id) => id !== one.id) })}>
                    {t.rules.unban}
                  </button>
                </li>
              ))}
            </ul>
          </>
        )}
        <p class="hint">{t.rules.hint}</p>
        <button type="submit" class="big go">
          {t.common.save}
        </button>
      </form>
    </Dialog>
  );
}

export function LogDialog({ group, onClose }: { group: Group; onClose: () => void }) {
  const store = useStore();
  const [entries, setEntries] = useState<LogEntry[] | null>(null);
  useEffect(() => {
    void store.backend.groupHistory(group.id).then(setEntries, () => setEntries([]));
  }, [group]);
  const told = (entry: LogEntry) => {
    const by = entry.mine ? t.chat.me : authorName(entry.by);
    const who = entry.who ? authorName(entry.who) : '';
    return t.log[entry.kind](by, entry.kind === 'renamed' ? plain(entry.name ?? '') : who);
  };
  return (
    <Dialog title={t.log.title} onClose={onClose}>
      <ul class="links">
        {entries?.map((entry, number) => (
          <li key={number}>
            <span>
              <bdi>{told(entry)}</bdi>
              <small class="meta"> {dateAndTime(entry.at)}</small>
            </span>
          </li>
        ))}
      </ul>
      <p class="hint">{t.log.hint}</p>
    </Dialog>
  );
}
