import {useEffect, useState} from 'react';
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
import {confirmation, isConfirmed, NAME_CHARS} from '../remove';

/** A file to remove, as a search lists it. */
export type RemoveTarget = {hash: string; size: number; paths: string[]};

/** Names listed for several files; the rest are counted. */
const NAMES_SHOWN = 10;

type Props = {
  /** Different files, in the order shown. */
  files: RemoveTarget[];
  /** One file's details, if they are loaded: its name is what is typed. */
  blob?: Blob;
  isSaving: boolean;
  onSavingChange: (isSaving: boolean) => void;
  onClose: () => void;
  onDone: (reply: RemoveReply) => void;
  onSignedOut: () => void;
};

function files(n: number): string {
  return `${count(n)} ${n === 1 ? 'file' : 'files'}`;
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
  files: targets,
  blob: given,
  isSaving,
  onSavingChange,
  onClose,
  onDone,
  onSignedOut,
}: Props) {
  const n = targets.length;
  const one = n === 1 ? targets[0] : null;
  // One file's name and paths, for typing and listing.
  const [blob, setBlob] = useState<Blob | null>(given ?? null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [typed, setTyped] = useState('');
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (one == null || given != null) return;
    const abort = new AbortController();
    fetchBlob(one.hash, abort.signal)
      .then(setBlob)
      .catch((e: unknown) => {
        if (abort.signal.aborted) return;
        if (e instanceof SignedOut) onSignedOut();
        else setLoadError(messageOf(e));
      });
    return () => abort.abort();
  }, [one, given, onSignedOut]);

  const isReady = one == null || blob != null;
  const expected = confirmation(n, blob?.name ?? null);
  const confirmed = isReady && isConfirmed(typed, expected);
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
      .then(onDone)
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut();
        else setError(messageOf(e));
      })
      .finally(() => onSavingChange(false));
  };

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
            {what}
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
            {isReady && (
              <VStack gap={1}>
                <Text>
                  {one != null
                    ? expected.length < NAME_CHARS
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
            {error != null && <Banner status="error" title="Delete failed" description={error} />}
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
