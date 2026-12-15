import {useEffect, useMemo, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Code} from '@astryxdesign/core/Code';
import {DialogHeader} from '@astryxdesign/core/Dialog';
import {HStack, Layout, LayoutContent, LayoutFooter, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {Skeleton} from '@astryxdesign/core/Skeleton';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {ApiError, blob as fetchBlob, removeFiles, SignedOut} from '../api';
import type {Blob, RemoveReply} from '../api';
import {bytes, count, splitPath} from '../format';
import type {SelectionContext} from '../folderSelection';
import {useOcr} from '../ocr';
import {confirmation, isConfirmed, isWholeName, NAME_CHARS} from '../remove';
import {InfoCheckbox} from './InfoCheckbox';

/** A file to remove, as a search lists it. */
export type RemoveTarget = {hash: string; size: number; paths: string[]};

/** Names listed for several files; the rest are counted. */
const NAMES_SHOWN = 10;

/** Folders and files ticked in the Folders view, listed at most. */
const SCOPE_SHOWN = 10;

type Props = {
  /** Different files, in the order shown. */
  files: RemoveTarget[];
  /** One file's details, if they are loaded: its name is what is typed. */
  blob?: Blob;
  /** Selected in the Folders view: what was ticked, and the files also elsewhere. */
  selection?: SelectionContext;
  wholeGroups?: number;
  isSaving: boolean;
  onSavingChange: (isSaving: boolean) => void;
  onClose: () => void;
  /**
   * Removed. To close the form is the caller's: if it stays open, it shows
   * what went wrong with some files, or the warning.
   */
  onDone: (reply: RemoveReply) => void;
  /** The request failed in a way that may have removed some files. */
  onMaybeChanged: () => void;
  onSignedOut: () => void;
};

function files(n: number): string {
  return `${count(n)} ${n === 1 ? 'file' : 'files'}`;
}

/** Whether a failure means nothing was removed: refused, or the store was busy. */
function isUnchanged(e: unknown): boolean {
  return e instanceof ApiError && [400, 403, 503].includes(e.status);
}

function messageOf(e: unknown): string {
  if (e instanceof ApiError && e.status === 503) {
    return 'The store is busy with another castle command. Nothing was deleted; try again when it has finished.';
  }
  return e instanceof Error ? e.message : String(e);
}

/**
 * Asks before files are removed from the store for good (`castle remove`):
 * says what that means, and wants the start of the name typed (one file) or
 * the number of files (several).
 */
export function RemoveForm({
  files: selected,
  blob: given,
  selection,
  wholeGroups,
  isSaving,
  onSavingChange,
  onClose,
  onDone,
  onMaybeChanged,
  onSignedOut,
}: Props) {
  const ocr = useOcr();
  // Files also ingested from paths outside the selection, left out if asked.
  const [isKeeping, setIsKeeping] = useState(false);
  const elsewhere = selection?.elsewhere;
  const targets = useMemo(
    () => (isKeeping && elsewhere != null ? selected.filter(f => !elsewhere.has(f.hash)) : selected),
    [isKeeping, elsewhere, selected],
  );
  const alsoElsewhere = isKeeping ? 0 : (elsewhere?.size ?? 0);
  const n = targets.length;
  const one = n === 1 ? targets[0] : null;
  // One file's name and paths, for typing and listing.
  const [blob, setBlob] = useState<Blob | null>(given ?? null);
  const [loadError, setLoadError] = useState<string | null>(null);
  // A partial deletion can split a group. A retry needs a fresh selection
  // and warning, even if the original confirmation is still typed.
  const [needsReview, setNeedsReview] = useState(false);
  const [typed, setTyped] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<RemoveReply | null>(null);
  const oneHash = one?.hash ?? null;

  useEffect(() => {
    // Of another file, or of none now (Keep files also elsewhere).
    setLoadError(null);
    if (oneHash == null || given != null) return;
    const abort = new AbortController();
    fetchBlob(oneHash, abort.signal)
      .then(setBlob)
      .catch((e: unknown) => {
        if (abort.signal.aborted) return;
        if (e instanceof SignedOut) onSignedOut();
        else setLoadError(messageOf(e));
      });
    return () => abort.abort();
  }, [oneHash, given, onSignedOut]);

  const isReady = one == null || blob != null;
  const expected = confirmation(n, blob?.name ?? null);
  const confirmed = !needsReview && isReady && isConfirmed(typed, expected, one == null);
  const [it, its, itWas] = n === 1 ? ['it', 'its', 'it was'] : ['them', 'their', 'they were'];
  const total = targets.reduce((sum, f) => sum + f.size, 0);

  const remove = () => {
    if (!confirmed || isSaving) return;
    onSavingChange(true);
    setError(null);
    removeFiles(
      targets.map(f => f.hash),
      n,
    )
      .then(reply => {
        // The removed files' OCR jobs are gone.
        ocr?.refresh();
        setDone(reply);
        onDone(reply);
      })
      .catch((e: unknown) => {
        if (e instanceof SignedOut) {
          onSignedOut();
          return;
        }
        setError(messageOf(e));
        if (!isUnchanged(e)) {
          if (wholeGroups != null) setNeedsReview(true);
          ocr?.refresh();
          onMaybeChanged();
        }
      })
      .finally(() => onSavingChange(false));
  };

  // Still open once done: something to say about it.
  if (done != null) {
    const k = done.removed.length;
    return (
      <Layout
        header={
          <DialogHeader
            title={k > 0 ? `Deleted ${files(k)}, ${bytes(done.bytes)}` : 'Nothing deleted'}
            onOpenChange={onClose}
          />
        }
        content={
          <LayoutContent>
            <VStack gap={3}>
              {done.warning != null && (
                <Banner
                  status="warning"
                  title="Not everything was forgotten"
                  description={done.warning}
                  collapsible={false}
                />
              )}
              {done.errors.length > 0 && (
                <Banner status="warning" title="Not deleted" collapsible={false}>
                  <List density="compact" edge="flush">
                    {done.errors.map(e => (
                      <ListItem key={e.hash} label={<Text wordBreak="break-all">{e.error}</Text>} />
                    ))}
                  </List>
                </Banner>
              )}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter>
            <HStack gap={2} hAlign="end">
              <Button label="Close" onClick={onClose} />
            </HStack>
          </LayoutFooter>
        }
      />
    );
  }

  const what =
    one != null ? (
      blob == null ? (
        loadError == null && <Skeleton height={48} />
      ) : (
        <VStack gap={1}>
          <Text weight="semibold" wordBreak="break-all">
            {blob.name}
          </Text>
          <Text type="supporting" color="secondary">
            {blob.sources.length === 1
              ? 'Added from this path:'
              : `Added from these ${count(blob.sources.length)} paths, all of which lose it:`}
          </Text>
          <List density="compact" edge="flush">
            {blob.sources.map(s => (
              <ListItem
                key={`${s.device}:${s.path}:${s.path_hex ?? ''}`}
                label={<Text wordBreak="break-all">{`${s.device}:${s.path}`}</Text>}
              />
            ))}
          </List>
        </VStack>
      )
    ) : (
      <VStack gap={1}>
        <List density="compact" edge="flush">
          {targets.slice(0, NAMES_SHOWN).map(f => (
            <ListItem
              key={f.hash}
              label={f.paths.length > 0 ? splitPath(f.paths[0])[0] : f.hash}
              description={bytes(f.size)}
            />
          ))}
        </List>
        {n > NAMES_SHOWN && (
          <Text type="supporting" color="secondary">
            and {count(n - NAMES_SHOWN)} more
          </Text>
        )}
      </VStack>
    );

  const scope = selection != null && selection.scope.length > 0 && (
    <VStack gap={1}>
      <Text type="supporting" color="secondary">
        {selection.excluded > 0
          ? `Selected, with ${count(selection.excluded)} ${selection.excluded === 1 ? 'folder or file' : 'folders or files'} under them left out:`
          : 'Selected:'}
      </Text>
      <List density="compact" edge="flush">
        {selection.scope.slice(0, SCOPE_SHOWN).map((label, i) => (
          // Two earlier versions of one file have the same label.
          <ListItem key={`${i}:${label}`} label={<Text wordBreak="break-all">{label}</Text>} />
        ))}
      </List>
      {selection.scope.length > SCOPE_SHOWN && (
        <Text type="supporting" color="secondary">
          and {count(selection.scope.length - SCOPE_SHOWN)} more
        </Text>
      )}
    </VStack>
  );

  const others = selection != null && alsoElsewhere > 0 && (
    <Banner
      status="warning"
      title={`${files(alsoElsewhere)} also elsewhere`}
      description={`${alsoElsewhere === 1 ? 'It was' : 'They were'} also added from paths outside the selection, on ${selection.elsewhereDevices.join(', ')}: deleted, ${alsoElsewhere === 1 ? 'it is' : 'they are'} gone there too.`}
      collapsible={false}>
      <List density="compact" edge="flush">
        {selection.otherPaths.map(p => (
          <ListItem
            key={`${p.device}:${p.path}:${p.path_hex ?? ''}`}
            label={<Text wordBreak="break-all">{`${p.device}:${p.path}`}</Text>}
          />
        ))}
      </List>
      {selection.otherPathCount > selection.otherPaths.length && (
        <Text type="supporting" color="secondary">
          and {count(selection.otherPathCount - selection.otherPaths.length)} more paths
        </Text>
      )}
    </Banner>
  );

  return (
    <Layout
      header={
        <DialogHeader
          title={`Delete ${files(n)} permanently?`}
          subtitle={bytes(total)}
          onOpenChange={isSaving ? undefined : onClose}
        />
      }
      content={
        <LayoutContent>
          <VStack gap={3}>
            {wholeGroups != null && wholeGroups > 0 && !needsReview && (
              <Banner
                status="warning"
                title={`${count(wholeGroups)} ${wholeGroups === 1 ? 'group' : 'groups'} would have no photo left`}
                collapsible={false}
              />
            )}
            {scope}
            {n > 0 && what}
            {others}
            {selection != null && (elsewhere?.size ?? 0) > 0 && (
              <InfoCheckbox
                label="Keep files also elsewhere"
                info="Leaves out the files also added from paths outside the selection: only files found nowhere else are deleted."
                value={isKeeping}
                onChange={on => {
                  setIsKeeping(on);
                  // What to type changes with the files.
                  setTyped('');
                }}
                isDisabled={isSaving}
              />
            )}
            {n === 0 && isKeeping && (
              <Text color="secondary">
                Every selected file is also elsewhere: nothing to delete.
              </Text>
            )}
            <Banner status="error" title="This cannot be undone" collapsible={false}>
              <List density="compact" edge="flush">
                <ListItem
                  label={
                    <Text>
                      Deletes {it} from the store, with {its} OCR text.
                    </Text>
                  }
                />
                <ListItem
                  label={
                    <Text>
                      Forgets {its} tags, corrections, and the paths {itWas} added from, at every
                      path and on every device.
                    </Text>
                  }
                />
                <ListItem
                  label={
                    <Text>
                      Adding the same content again is refused unless you run{' '}
                      <Code>castle ingest --allow-removed</Code>.
                    </Text>
                  }
                />
                <ListItem
                  label={
                    <Text>
                      Replicas lose {it} the next time you run <Code>castle replicate</Code>; backups
                      taken earlier keep their copies.
                    </Text>
                  }
                />
              </List>
            </Banner>
            {loadError != null && (
              <Banner status="error" title="Could not load this file" description={loadError} />
            )}
            {isReady && n > 0 && !needsReview && (
              <VStack gap={1}>
                <Text>
                  {one != null
                    ? isWholeName(blob?.name ?? '')
                      ? 'To confirm, type its whole name: '
                      : `To confirm, type the first ${NAME_CHARS} characters of its name: `
                    : 'To confirm, type the number of files: '}
                  <Code>{expected}</Code>
                </Text>
                <TextInput
                  label="Confirmation"
                  isLabelHidden
                  size="sm"
                  value={typed}
                  onChange={setTyped}
                  onEnter={remove}
                  isDisabled={isSaving}
                  inputMode={one == null ? 'numeric' : undefined}
                  autoComplete="off"
                  autoCapitalize="off"
                  hasAutoCorrect={false}
                  hasSpellCheck={false}
                  hasAutoFocus
                  width="100%"
                />
              </VStack>
            )}
            {error != null && (
              <Banner
                status="error"
                title="Delete failed"
                description={needsReview ? `${error} Close this dialog and review the groups before retrying.` : error}
              />
            )}
          </VStack>
        </LayoutContent>
      }
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            <Button label="Cancel" variant="secondary" isDisabled={isSaving} onClick={onClose} />
            <Button
              label={`Delete ${files(n)}`}
              variant="destructive"
              isDisabled={!confirmed}
              isLoading={isSaving}
              onClick={remove}
            />
          </HStack>
        </LayoutFooter>
      }
    />
  );
}
