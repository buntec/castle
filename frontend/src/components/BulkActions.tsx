import {useMemo, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, Layout, LayoutContent, LayoutFooter, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Tokenizer} from '@astryxdesign/core/Tokenizer';
import {Toolbar} from '@astryxdesign/core/Toolbar';
import type {SearchSource} from '@astryxdesign/core/Typeahead';
import {ApiError, batch, SignedOut} from '../api';
import type {BatchChange, BatchReply, Hit, RemoveReply} from '../api';
import {bytes, count} from '../format';
import {useOcr} from '../ocr';
import {removeAllowed} from '../remove';
import {tagItem, tagSource} from '../tagSource';
import {OcrForm} from './Ocr';
import type {OcrOutcome} from './Ocr';
import {RemoveForm} from './Remove';
import type {TagItem} from '../tagSource';

/** From this many files on, a change asks once more before it is made. */
const CONFIRM_AT = 50;

type Action = 'add' | 'remove' | 'correct' | 'ocr' | 'delete';

const ACTIONS: Action[] = ['add', 'remove', 'correct', 'ocr', 'delete'];

/** The actions that change files' tags or corrections, in one batch. */
type BatchAction = Exclude<Action, 'ocr' | 'delete'>;

type Props = {
  /** The selected files, in the order they are shown. */
  selected: Hit[];
  /** Results are shown: the toolbar stays, so that picking moves nothing. */
  hasResults: boolean;
  onClearSelection: () => void;
  /** These files changed: the results and their details are out of date. */
  onChanged: (hashes: string[]) => void;
  /** These files were removed from the store. */
  onRemoved: (hashes: string[]) => void;
  onSignedOut: () => void;
};

type UndoStep = {hashes: string[]; change: BatchChange};

/** What was done, as the server reports it. */
type Outcome = {
  title: string;
  description: string | null;
  /** Each file once. */
  errors: BatchReply['errors'];
  /** The change back, for tags only: one request per tag. */
  undo: UndoStep[] | null;
  /** Done, but with something left to know about. */
  isWarning?: boolean;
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

/** Tags as the server takes them: equal ignoring case and spacing are one. */
function distinctTags(tags: string[]): string[] {
  const seen = new Set<string>();
  return tags.filter(t => {
    // Upper then lower case folds more than lower case alone (ß, SS).
    const key = t.trim().replace(/\s+/g, ' ').normalize('NFD').toUpperCase().toLowerCase().normalize('NFC');
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function distinctErrors(errors: BatchReply['errors']): BatchReply['errors'] {
  const seen = new Set<string>();
  return errors.filter(e => !seen.has(e.hash) && seen.add(e.hash) != null);
}

function failedText(errors: BatchReply['errors']): string {
  return errors.length > 0 ? `${files(errors.length)} could not be changed.` : '';
}

type Done = {action: BatchAction; tags: string[]; isReset: boolean; reply: BatchReply};

/** Errors listed at most; the rest are counted. */
const ERRORS_SHOWN = 50;

function ocrOutcomeOf({reply, files: n}: OcrOutcome): Outcome {
  const queued = reply.jobs.length;
  const skipped = n - queued;
  return {
    title: queued > 0 ? `OCR of ${files(queued)} started` : 'Nothing to OCR',
    description:
      skipped > 0
        ? `${files(skipped)} not queued; below, why.`
        : 'Their text becomes searchable as each one is done.',
    errors: distinctErrors(reply.errors),
    undo: null,
  };
}

function removeOutcomeOf(reply: RemoveReply): Outcome {
  const n = reply.removed.length;
  const errors = distinctErrors(reply.errors);
  const notFound = errors.length > 0 ? `${files(errors.length)} could not be found.` : '';
  return {
    title: n > 0 ? `Deleted ${files(n)}, ${bytes(reply.bytes)}` : 'Nothing deleted',
    description: [notFound, reply.warning ?? ''].filter(s => s !== '').join(' ') || null,
    errors,
    undo: null,
    isWarning: reply.warning != null || n === 0,
  };
}

function outcomeOf({action, tags, isReset, reply}: Done): Outcome {
  const changed = reply.changed.length;
  const same = reply.files - changed;
  // The tags as the store spells them, where any changed.
  const shown =
    reply.tag_changes.length > 0
      ? distinctTags(reply.tag_changes.map(c => c.tag))
      : distinctTags(tags);
  const them = shown.length === 1 ? 'it' : 'them';
  let title: string;
  let rest = '';
  if (action === 'add') {
    title = `Added ${tagNames(shown)} to ${files(changed)}`;
    if (same > 0) rest = `${files(same)} already had ${them}.`;
  } else if (action === 'remove') {
    title = `Removed ${tagNames(shown)} from ${files(changed)}`;
    if (same > 0) rest = `${files(same)} did not have ${them}.`;
  } else if (isReset) {
    title = `Undid the corrections of ${files(changed)}`;
    if (same > 0) rest = `${files(same)} had none.`;
  } else {
    title = `Corrected ${files(changed)}`;
    if (same > 0) rest = `${files(same)} already were so.`;
  }
  const place = reply.place != null ? `Location taken to be ${reply.place}.` : '';
  const errors = distinctErrors(reply.errors);
  const description = [rest, place, failedText(errors)].filter(s => s !== '').join(' ');
  const undo =
    action === 'correct' || reply.tag_changes.length === 0
      ? null
      : reply.tag_changes.map(c => ({
          hashes: c.hashes,
          change: c.added ? {remove_tags: [c.tag]} : {add_tags: [c.tag]},
        }));
  return {title, description: description || null, errors, undo};
}

/**
 * What can be done to the selected files at once: add or remove tags, or
 * correct the capture time or location. Each is one request, so one write.
 */
export function BulkActions({
  selected,
  hasResults,
  onClearSelection,
  onChanged,
  onRemoved,
  onSignedOut,
}: Props) {
  const [action, setAction] = useState<Action | null>(null);
  // The files to delete, as selected when asked: a search again (after an
  // OCR job, say) must not change what the open dialog deletes.
  const [deleting, setDeleting] = useState<Hit[]>([]);
  const [isSaving, setIsSaving] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [undoError, setUndoError] = useState<string | null>(null);
  const [isUndoing, setIsUndoing] = useState(false);
  const hasOcr = useOcr() != null;
  const canRemove = removeAllowed();

  // One request per tag. What was undone stays undone if a later step
  // fails; the steps left can be tried again.
  const undo = async (steps: UndoStep[]) => {
    setIsUndoing(true);
    setUndoError(null);
    const changed = new Set<string>();
    let errors: BatchReply['errors'] = [];
    let done = 0;
    try {
      for (const step of steps) {
        const reply = await batch(step.hashes, step.change);
        reply.changed.forEach(h => changed.add(h));
        errors = distinctErrors([...errors, ...reply.errors]);
        done += 1;
      }
      setOutcome({
        title: `Undone: ${files(changed.size)} changed back`,
        description: failedText(errors) || null,
        errors,
        undo: null,
      });
    } catch (e) {
      if (e instanceof SignedOut) onSignedOut();
      else {
        setUndoError(messageOf(e));
        setOutcome(o => (o == null ? o : {...o, undo: steps.slice(done)}));
      }
    } finally {
      setIsUndoing(false);
      if (changed.size > 0) onChanged([...changed]);
    }
  };

  const status = undoError != null ? 'error' : outcome?.errors.length || outcome?.isWarning ? 'warning' : 'success';

  return (
    <VStack gap={2}>
      {/* Shown while there are results, so that picking the first file
          moves nothing. */}
      {hasResults && (
        <Toolbar
          label="Change the selected files"
          size="sm"
          variant="muted"
          startContent={
            <HStack gap={1}>
              {ACTIONS.filter(
                a => (hasOcr || a !== 'ocr') && (canRemove || a !== 'delete'),
              ).map(a => (
                <Button
                  key={a}
                  label={TITLES[a]}
                  size="sm"
                  variant={a === 'delete' ? 'destructive' : undefined}
                  // Not while an undo runs: its outcome would replace this one's.
                  isDisabled={selected.length === 0 || isUndoing}
                  onClick={() => {
                    if (a === 'delete') setDeleting(selected);
                    setAction(a);
                  }}
                />
              ))}
            </HStack>
          }
          endContent={
            <HStack gap={1} vAlign="center">
              <Text type="supporting" color="secondary">
                {selected.length === 0
                  ? 'Pick files to change many at once'
                  : `${files(selected.length)} selected`}
              </Text>
              <Button
                label="Unselect all"
                size="sm"
                variant="ghost"
                isDisabled={selected.length === 0}
                onClick={onClearSelection}
              />
            </HStack>
          }
        />
      )}
      {outcome != null && (
        <Banner
          status={status}
          title={undoError != null ? 'Undo not finished' : outcome.title}
          description={undoError ?? outcome.description ?? undefined}
          isDismissable={!isUndoing}
          onDismiss={() => {
            setOutcome(null);
            setUndoError(null);
          }}
          endContent={
            outcome.undo != null &&
            outcome.undo.length > 0 && (
              <Button
                label={undoError != null ? 'Try undo again' : 'Undo'}
                size="sm"
                isLoading={isUndoing}
                onClick={() => outcome.undo != null && void undo(outcome.undo)}
              />
            )
          }>
          {outcome.errors.length > 0 && (
            <List density="compact">
              {outcome.errors.slice(0, ERRORS_SHOWN).map(e => (
                <ListItem key={e.hash} label={e.hash} description={e.error} />
              ))}
            </List>
          )}
          {outcome.errors.length > ERRORS_SHOWN && (
            <Text type="supporting" color="secondary">
              and {count(outcome.errors.length - ERRORS_SHOWN)} more
            </Text>
          )}
        </Banner>
      )}
      <Dialog
        isOpen={action != null}
        // Stays open while it saves: its reply belongs to it.
        onOpenChange={open => !open && !isSaving && setAction(null)}
        width={480}
        purpose="form">
        {action === 'ocr' && (
          <OcrForm
            selected={selected}
            isSaving={isSaving}
            onSavingChange={setIsSaving}
            onClose={() => setAction(null)}
            onDone={done => {
              setAction(null);
              setUndoError(null);
              setOutcome(ocrOutcomeOf(done));
            }}
            onSignedOut={onSignedOut}
          />
        )}
        {action === 'delete' && (
          <RemoveForm
            files={deleting}
            isSaving={isSaving}
            onSavingChange={setIsSaving}
            onClose={() => setAction(null)}
            onDone={reply => {
              setAction(null);
              setUndoError(null);
              setOutcome(removeOutcomeOf(reply));
              onRemoved(reply.removed);
            }}
            onMaybeChanged={() => onRemoved([])}
            onSignedOut={onSignedOut}
          />
        )}
        {action != null && action !== 'ocr' && action !== 'delete' && (
          <BulkForm
            action={action}
            selected={selected}
            isSaving={isSaving}
            onSavingChange={setIsSaving}
            onClose={() => setAction(null)}
            onDone={done => {
              setAction(null);
              setUndoError(null);
              setOutcome(outcomeOf(done));
              onChanged(done.reply.changed);
            }}
            onSignedOut={onSignedOut}
          />
        )}
      </Dialog>
    </VStack>
  );
}

type FormProps = {
  action: BatchAction;
  selected: Hit[];
  isSaving: boolean;
  onSavingChange: (isSaving: boolean) => void;
  onClose: () => void;
  onDone: (done: Done) => void;
  onSignedOut: () => void;
};

const TITLES: Record<Action, string> = {
  add: 'Add tags',
  remove: 'Remove tags',
  correct: 'Correct',
  ocr: 'OCR',
  delete: 'Delete',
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

function BulkForm({
  action,
  selected,
  isSaving,
  onSavingChange,
  onClose,
  onDone,
  onSignedOut,
}: FormProps) {
  const [tags, setTags] = useState<TagItem[]>([]);
  const [taken, setTaken] = useState('');
  const [location, setLocation] = useState('');
  const [isReset, setIsReset] = useState(false);
  const [isConfirming, setIsConfirming] = useState(false);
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
        : isReset
          ? `Undo the corrections of ${files(n)}`
          : `Correct ${files(n)}`;

  const save = () => {
    if (!hasChange || isSaving) return;
    if (needsConfirm && !isConfirming) {
      setIsConfirming(true);
      return;
    }
    onSavingChange(true);
    setError(null);
    batch(
      selected.map(h => h.hash),
      change,
    )
      .then(reply => onDone({action, tags: names, isReset, reply}))
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut();
        else {
          setError(messageOf(e));
          setIsConfirming(false);
        }
      })
      .finally(() => onSavingChange(false));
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
          isDisabled={isReset || isConfirming || isSaving}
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
          isDisabled={isReset || isConfirming || isSaving}
          hasClear
        />
        <CheckboxInput
          label="Undo corrections instead"
          description="Back to the capture time and location each file itself says"
          value={isReset}
          onChange={setIsReset}
          isDisabled={isConfirming || isSaving}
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
        isDisabled={isConfirming || isSaving}
        width="100%"
      />
    );

  return (
    <Layout
      header={
        <DialogHeader
          title={TITLES[action]}
          subtitle={files(n)}
          onOpenChange={isSaving ? undefined : onClose}
        />
      }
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
              isDisabled={isSaving}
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
