import {useMemo, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, Layout, LayoutContent, LayoutFooter, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {TableSelectionToolbar} from '@astryxdesign/core/Table';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Tokenizer} from '@astryxdesign/core/Tokenizer';
import type {SearchSource} from '@astryxdesign/core/Typeahead';
import {ApiError, batch, SignedOut} from '../api';
import type {BatchChange, BatchReply, Hit} from '../api';
import {count} from '../format';
import {tagItem, tagSource} from '../tagSource';
import type {TagItem} from '../tagSource';

/** From this many files on, a change asks once more before it is made. */
const CONFIRM_AT = 50;

type Action = 'add' | 'remove' | 'correct';

type Props = {
  /** The selected files, in the order they are shown. */
  selected: Hit[];
  /** Results are shown: the toolbar stays, so that picking moves nothing. */
  hasResults: boolean;
  onClearSelection: () => void;
  /** Files changed: the results and details are out of date. */
  onChanged: () => void;
  onSignedOut: () => void;
};

/** What was done, as the server reports it. */
type Outcome = {
  title: string;
  description: string | null;
  errors: BatchReply['errors'];
  /** The change back, for tags only: one request per tag. */
  undo: {hashes: string[]; change: BatchChange}[] | null;
  isUndo: boolean;
};

function files(n: number): string {
  return `${count(n)} ${n === 1 ? 'file' : 'files'}`;
}

function tagNames(tags: string[]): string {
  return tags.length === 1 ? `“${tags[0]}”` : `${tags.length} tags`;
}

function messageOf(e: unknown): string {
  if (e instanceof ApiError && e.status === 503) {
    return 'The store is busy with another castle command. Try again when it has finished.';
  }
  return e instanceof Error ? e.message : String(e);
}

function outcomeOf(action: Action, tags: string[], reply: BatchReply, isUndo: boolean): Outcome {
  const changed = reply.changed.length;
  const same = reply.files - changed;
  let title: string;
  let rest: string;
  if (isUndo) {
    title = `Undone: ${files(changed)} changed back`;
    rest = '';
  } else if (action === 'add') {
    title = `Added ${tagNames(tags)} to ${files(changed)}`;
    rest = same > 0 ? `${files(same)} already had ${tags.length === 1 ? 'it' : 'them'}.` : '';
  } else if (action === 'remove') {
    title = `Removed ${tagNames(tags)} from ${files(changed)}`;
    rest = same > 0 ? `${files(same)} did not have ${tags.length === 1 ? 'it' : 'them'}.` : '';
  } else {
    title = `Corrected ${files(changed)}`;
    rest = same > 0 ? `${files(same)} already were so.` : '';
  }
  const place = reply.place != null ? `Location taken to be ${reply.place}.` : '';
  const description = [rest, place].filter(s => s !== '').join(' ');
  const undo =
    isUndo || action === 'correct' || reply.tag_changes.length === 0
      ? null
      : reply.tag_changes.map(c => ({
          hashes: c.hashes,
          change: c.added ? {remove_tags: [c.tag]} : {add_tags: [c.tag]},
        }));
  return {title, description: description || null, errors: reply.errors, undo, isUndo};
}

/**
 * What can be done to the selected files at once: add or remove tags, or
 * correct the capture time or location. Each is one request, so one write.
 */
export function BulkActions({selected, hasResults, onClearSelection, onChanged, onSignedOut}: Props) {
  const [action, setAction] = useState<Action | null>(null);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [undoError, setUndoError] = useState<string | null>(null);
  const [isUndoing, setIsUndoing] = useState(false);

  const selection = useMemo(
    () => ({
      selectedKeys: new Set(selected.map(h => h.hash)) as ReadonlySet<string>,
      selectedCount: selected.length,
      // The toolbar hides itself without a selection; it stays, so that
      // picking the first file moves nothing.
      hasSelection: hasResults,
      clearSelection: onClearSelection,
    }),
    [selected, hasResults, onClearSelection],
  );

  const undo = async (steps: NonNullable<Outcome['undo']>) => {
    setIsUndoing(true);
    setUndoError(null);
    try {
      let last: BatchReply | null = null;
      const changed = new Set<string>();
      for (const step of steps) {
        last = await batch(step.hashes, step.change);
        last.changed.forEach(h => changed.add(h));
      }
      if (last != null) {
        setOutcome(
          outcomeOf('add', [], {...last, changed: [...changed], files: changed.size}, true),
        );
      }
      onChanged();
    } catch (e) {
      if (e instanceof SignedOut) onSignedOut();
      else setUndoError(messageOf(e));
    } finally {
      setIsUndoing(false);
    }
  };

  return (
    <VStack gap={2}>
      {hasResults && (
        <TableSelectionToolbar
          selection={selection}
          renderSelectionLabel={n =>
            n === 0 ? 'Pick files to change many at once' : `${files(n)} selected`
          }
          clearLabel="Unselect all"
          startContent={
            <HStack gap={1}>
              <Button label="Add tags" size="sm" isDisabled={selected.length === 0}
                onClick={() => setAction('add')}
              />
              <Button label="Remove tags" size="sm" isDisabled={selected.length === 0}
                onClick={() => setAction('remove')}
              />
              <Button label="Correct" size="sm" isDisabled={selected.length === 0}
                onClick={() => setAction('correct')}
              />
            </HStack>
          }
        />
      )}
      {outcome != null && (
        <Banner
          status={outcome.errors.length > 0 ? 'warning' : 'success'}
          title={outcome.title}
          description={
            undoError ??
            outcome.description ??
            (outcome.errors.length > 0
              ? `${files(outcome.errors.length)} could not be changed.`
              : undefined)
          }
          isDismissable
          onDismiss={() => setOutcome(null)}
          endContent={
            outcome.undo != null && (
              <Button
                label="Undo"
                size="sm"
                isLoading={isUndoing}
                onClick={() => outcome.undo != null && void undo(outcome.undo)}
              />
            )
          }>
          {outcome.errors.length > 0 && (
            <List density="compact">
              {outcome.errors.map(e => (
                <ListItem key={e.hash} label={e.hash} description={e.error} />
              ))}
            </List>
          )}
        </Banner>
      )}
      <Dialog
        isOpen={action != null}
        onOpenChange={open => !open && setAction(null)}
        width={480}
        purpose="form">
        {action != null && (
          <BulkForm
            action={action}
            selected={selected}
            onClose={() => setAction(null)}
            onDone={(tags, reply) => {
              setAction(null);
              setUndoError(null);
              setOutcome(outcomeOf(action, tags, reply, false));
              onChanged();
            }}
            onSignedOut={onSignedOut}
          />
        )}
      </Dialog>
    </VStack>
  );
}

type FormProps = {
  action: Action;
  selected: Hit[];
  onClose: () => void;
  onDone: (tags: string[], reply: BatchReply) => void;
  onSignedOut: () => void;
};

const TITLES: Record<Action, string> = {
  add: 'Add tags',
  remove: 'Remove tags',
  correct: 'Correct',
};

/** The tags the selected files have, with how many of them have each. */
function selectionTags(selected: Hit[]): SearchSource<TagItem> {
  const counts = new Map<string, number>();
  for (const hit of selected) {
    for (const t of hit.tags) counts.set(t, (counts.get(t) ?? 0) + 1);
  }
  const all = [...counts].sort(([a], [b]) => a.localeCompare(b));
  return {
    async search(query: string) {
      const q = query.trim().toLowerCase();
      return all.filter(([t]) => t.toLowerCase().includes(q)).map(([t, n]) => tagItem(t, n));
    },
    bootstrap() {
      return this.search('');
    },
  };
}

function BulkForm({action, selected, onClose, onDone, onSignedOut}: FormProps) {
  const [tags, setTags] = useState<TagItem[]>([]);
  const [taken, setTaken] = useState('');
  const [location, setLocation] = useState('');
  const [isReset, setIsReset] = useState(false);
  const [isConfirming, setIsConfirming] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const removable = useMemo(() => selectionTags(selected), [selected]);

  const n = selected.length;
  const names = tags.map(t => t.label);
  const change: BatchChange = {};
  if (action === 'add') change.add_tags = names;
  if (action === 'remove') change.remove_tags = names;
  if (action === 'correct') {
    if (isReset) {
      change.taken_at = null;
      change.location = null;
    } else {
      if (taken.trim() !== '') change.taken_at = taken;
      if (location.trim() !== '') change.location = location;
    }
  }
  const hasChange =
    action === 'correct'
      ? change.taken_at !== undefined || change.location !== undefined
      : names.length > 0;
  // Tags can be undone afterwards; a correction replaces each file's own.
  const needsConfirm = n >= CONFIRM_AT || (action === 'correct' && n > 1);

  const label =
    action === 'add'
      ? `Add ${names.length > 0 ? tagNames(names) : 'tags'} to ${files(n)}`
      : action === 'remove'
        ? `Remove ${names.length > 0 ? tagNames(names) : 'tags'} from ${files(n)}`
        : `Correct ${files(n)}`;

  const save = () => {
    if (!hasChange) return;
    if (needsConfirm && !isConfirming) {
      setIsConfirming(true);
      return;
    }
    setIsSaving(true);
    setError(null);
    batch(
      selected.map(h => h.hash),
      change,
    )
      .then(reply => onDone(names, reply))
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut();
        else {
          setError(messageOf(e));
          setIsConfirming(false);
        }
      })
      .finally(() => setIsSaving(false));
  };

  const confirmText =
    action === 'correct'
      ? isReset
        ? `The capture time and location of ${files(n)} go back to what each file says.`
        : `This replaces the ${[
            change.taken_at !== undefined ? 'capture time' : null,
            change.location !== undefined ? 'location' : null,
          ]
            .filter(s => s != null)
            .join(' and ')} of ${files(n)}, and cannot be undone in one step.`
      : `This changes ${files(n)}. Undo is offered afterwards.`;

  const form =
    action === 'correct' ? (
      <VStack gap={3}>
        <TextInput
          label="Taken"
          size="sm"
          description="2019-06-14 12:30, 2019-06-14, 2019-06 or 2019. Local time. Empty: left as it is."
          value={taken}
          onChange={setTaken}
          onEnter={save}
          isDisabled={isReset || isConfirming}
          hasAutoFocus
          hasClear
        />
        <TextInput
          label="Location"
          size="sm"
          description="A city or town (Lisbon, or Paris, Texas) or latitude,longitude. Empty: left as it is."
          value={location}
          onChange={setLocation}
          onEnter={save}
          isDisabled={isReset || isConfirming}
          hasClear
        />
        <CheckboxInput
          label="Undo corrections instead"
          description="Back to the capture time and location each file itself says"
          value={isReset}
          onChange={setIsReset}
          isDisabled={isConfirming}
        />
      </VStack>
    ) : (
      <Tokenizer
        label={action === 'add' ? 'Tags to add' : 'Tags to remove'}
        placeholder={action === 'add' ? 'Type a tag' : 'Pick a tag'}
        searchSource={action === 'add' ? tagSource : removable}
        value={tags}
        onChange={setTags}
        hasCreate={action === 'add'}
        hasEntriesOnFocus
        hasAutoFocus
        emptySearchText={
          action === 'add' ? 'Type a new tag and press Enter' : 'The selected files have no such tag'
        }
        isDisabled={isConfirming}
        width="100%"
      />
    );

  return (
    <Layout
      header={<DialogHeader title={TITLES[action]} subtitle={files(n)} onOpenChange={onClose} />}
      content={
        <LayoutContent>
          <VStack gap={3}>
            {form}
            {isConfirming && <Banner status="warning" title="Sure?" description={confirmText} />}
            {error != null && <Banner status="error" title="Not saved" description={error} />}
            {action === 'remove' && selected.every(h => h.tags.length === 0) && (
              <Text type="supporting" color="secondary">
                The selected files have no tags.
              </Text>
            )}
          </VStack>
        </LayoutContent>
      }
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            <Button
              label={isConfirming ? 'Back' : 'Cancel'}
              variant="secondary"
              onClick={isConfirming ? () => setIsConfirming(false) : onClose}
            />
            <Button
              label={isConfirming ? `Yes, ${label.charAt(0).toLowerCase()}${label.slice(1)}` : label}
              variant="primary"
              isDisabled={!hasChange}
              isLoading={isSaving}
              onClick={save}
            />
          </HStack>
        </LayoutFooter>
      }
    />
  );
}
