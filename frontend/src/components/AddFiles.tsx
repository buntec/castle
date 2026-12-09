import {useEffect, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Card} from '@astryxdesign/core/Card';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {EmptyState} from '@astryxdesign/core/EmptyState';
import {Icon} from '@astryxdesign/core/Icon';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack, Layout, LayoutContent, LayoutFooter, VStack} from '@astryxdesign/core/Layout';
import {List, ListItem} from '@astryxdesign/core/List';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Tokenizer} from '@astryxdesign/core/Tokenizer';
import {Upload} from 'lucide-react';
import {SignedOut, ingestInfo} from '../api';
import type {IngestInfo} from '../api';
import {bytes, count} from '../format';
import {isRunning, useIngest} from '../ingest';
import type {Run} from '../ingest';
import {deviceProblem, folderPrefix, isExcluded} from '../ingestFiles';
import {readStored, writeStored} from '../storage';
import {distinctTags, tagProblem, taggedText} from '../tags';
import {tagSource} from '../tagSource';
import type {TagItem} from '../tagSource';
import {InfoCheckbox} from './InfoCheckbox';

/** The device name last used, a UI preference like the theme. */
const DEVICE_KEY = 'castle-ingest-device';
const DEFAULT_DEVICE = 'web';
/** Failed files listed at most; the rest are counted. */
const FAILURES_SHOWN = 100;

function files(n: number): string {
  return `${count(n)} ${n === 1 ? 'file' : 'files'}`;
}

/** Ask the browser for files, or a folder's files: an input made for the
 *  moment, so the page has none lying around. */
function pick(isFolder: boolean, onPicked: (files: File[]) => void) {
  const input = document.createElement('input');
  input.type = 'file';
  input.multiple = true;
  input.webkitdirectory = isFolder;
  input.hidden = true;
  const done = () => input.remove();
  input.addEventListener('change', () => {
    onPicked(Array.from(input.files ?? []));
    done();
  });
  input.addEventListener('cancel', done);
  // Some browsers only report a choice for an input in the page.
  document.body.append(input);
  input.click();
}

/** What a run did, in a few words. */
function tally(run: Run): string {
  const parts = [
    `${count(run.stored)} new`,
    run.known > 0 ? `${count(run.known)} already in the store` : null,
    run.unchanged > 0 ? `${count(run.unchanged)} unchanged` : null,
    run.removed > 0 ? `${count(run.removed)} removed before` : null,
    run.excluded > 0 ? `${count(run.excluded)} skipped by name` : null,
    run.failures.length > 0 ? `${count(run.failures.length)} failed` : null,
  ];
  return parts.filter(p => p != null).join(', ');
}

/** What the run's tags did, once there is something to say. */
function tagLine(run: Run): string | null {
  if (run.tags.length === 0 || run.tagged + run.alreadyTagged === 0) return null;
  return taggedText(run.tags, run.tagged, run.alreadyTagged);
}

function headline(run: Run): string {
  switch (run.phase) {
    case 'checking':
      return run.isWaiting
        ? 'Waiting for another castle command to finish…'
        : 'Checking which files are new…';
    case 'uploading':
      return run.isWaiting
        ? 'Waiting for another castle command to finish…'
        : `Adding ${files(run.toSend)}…`;
    case 'done':
      return run.failures.length > 0 ? 'Done, with errors' : 'Done';
    case 'cancelled':
      return 'Cancelled: files added so far stay in the store';
    case 'stopped':
      return 'Stopped';
  }
}

function percentOf(run: Run): number {
  if (run.bytes > 0) return Math.round((run.sentBytes / run.bytes) * 100);
  return run.toSend > 0 ? Math.round((run.finished / run.toSend) * 100) : 0;
}

/**
 * The header's *Add files* button, which opens the dialog; while files are
 * being added, it says how far along they are.
 */
export function AddFilesButton() {
  const ingest = useIngest();
  if (ingest == null) return null;
  const {run} = ingest;
  return (
    <Button
      label={isRunning(run) && run != null ? `Adding files ${percentOf(run)}%` : 'Add files'}
      tooltip="Add files and folders to the store"
      icon={<Icon icon={Upload} size="sm" />}
      variant="ghost"
      size="sm"
      onClick={() => ingest.setDialogOpen(true)}
    />
  );
}

/** The *Add files* dialog: pick or drop, then follow the upload. */
export function AddFilesDialog({onSignedOut}: {onSignedOut: () => void}) {
  const ingest = useIngest();
  if (ingest == null) return null;
  const close = () => ingest.setDialogOpen(false);
  return (
    <Dialog isOpen={ingest.isDialogOpen} onOpenChange={ingest.setDialogOpen} width={560} purpose="form">
      {ingest.isDialogOpen &&
        (ingest.run != null ? (
          <Progress run={ingest.run} onClose={close} />
        ) : (
          <Pick onClose={close} onSignedOut={onSignedOut} />
        ))}
    </Dialog>
  );
}

function Pick({onClose, onSignedOut}: {onClose: () => void; onSignedOut: () => void}) {
  const ingest = useIngest();
  const [info, setInfo] = useState<IngestInfo | null>(null);
  const [device, setDevice] = useState(() => readStored(DEVICE_KEY) ?? DEFAULT_DEVICE);
  const [folder, setFolder] = useState('');
  const [ocr, setOcr] = useState<boolean | null>(null);
  const [allowRemoved, setAllowRemoved] = useState(false);
  // Not remembered, unlike the device: old tags are not given by mistake.
  const [tags, setTags] = useState<TagItem[]>([]);
  // Typed, not yet confirmed with Enter: not a tag yet, and not to be lost.
  const [tagQuery, setTagQuery] = useState('');

  useEffect(() => {
    const abort = new AbortController();
    ingestInfo(abort.signal)
      .then(setInfo)
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut();
        // Otherwise: no free space known, OCR off; the upload says the rest.
      });
    return () => abort.abort();
  }, [onSignedOut]);

  if (ingest == null) return null;
  const {selection} = ingest;
  const total = selection.reduce((n, e) => n + e.file.size, 0);
  const deviceError = deviceProblem(device);
  const prefix = folderPrefix(folder);
  // As the server checks it: with the folder put before it.
  const skipped = selection.filter(e => isExcluded((prefix ?? '') + e.path)).length;
  const isOcr = ocr ?? info?.ocr_on_ingest ?? false;
  const isTight = info?.free_bytes != null && total > info.free_bytes;
  const tagNames = distinctTags(tags.map(t => t.label));
  const tagError = tagNames.map(tagProblem).find(p => p != null) ?? null;
  const isTagPending = tagQuery.trim() !== '';
  const canStart =
    selection.length > 0 &&
    deviceError == null &&
    prefix != null &&
    tagError == null &&
    !isTagPending &&
    !ingest.isReading;

  const start = () => {
    if (!canStart || prefix == null) return;
    writeStored(DEVICE_KEY, device);
    ingest.start({device, prefix, allowRemoved, ocr: isOcr, tags: tagNames});
  };

  return (
    <Layout
      header={
        <DialogHeader
          title="Add files"
          onOpenChange={onClose}
          endContent={
            <InfoTip
              label="About adding files"
              content="Copies go into the store, as castle ingest makes them; the originals stay as they are. Files unchanged since they were last added are not sent again."
            />
          }
        />
      }
      content={
        <LayoutContent>
          <VStack gap={3}>
            <Card variant={ingest.isDragging ? 'blue' : 'muted'}>
              <EmptyState
                isCompact
                icon={<Icon icon={Upload} size="lg" />}
                title={ingest.isDragging ? 'Drop to add' : 'Drop files or folders here'}
                actions={
                  <>
                    <Button
                      label="Choose files…"
                      size="sm"
                      onClick={() => pick(false, picked => ingest.addFiles(picked, () => ''))}
                    />
                    <Button
                      label="Choose folder…"
                      size="sm"
                      onClick={() =>
                        pick(true, picked => ingest.addFiles(picked, f => f.webkitRelativePath))
                      }
                    />
                  </>
                }
              />
            </Card>
            {ingest.isReading && (
              <HStack gap={2} vAlign="center">
                <Spinner size="sm" />
                <Text color="secondary">Reading folders…</Text>
              </HStack>
            )}
            {selection.length > 0 && (
              <HStack gap={2} vAlign="center" hAlign="between">
                <Text weight="medium" hasTabularNumbers>
                  {files(selection.length)}, {bytes(total)}
                  {skipped > 0 && ` (${count(skipped)} skipped by name, such as .DS_Store)`}
                </Text>
                <Button label="Clear" size="sm" variant="ghost" onClick={ingest.clearSelection} />
              </HStack>
            )}
            {ingest.selectionErrors.length > 0 && (
              <Banner
                status="warning"
                title="Some files could not be read"
                description={ingest.selectionErrors.slice(0, 5).join('\n')}
              />
            )}
            {isTight && info?.free_bytes != null && (
              <Banner
                status="warning"
                title="These files may not fit"
                description={`The store's disk has ${bytes(info.free_bytes)} free. Files the store has already take no more space.`}
              />
            )}
            <TextInput
              label="Device"
              labelTooltip="Logged as where the files come from, as castle ingest --device. Shown at the top of the Folders view."
              value={device}
              onChange={setDevice}
              status={deviceError != null ? {type: 'error', message: deviceError} : undefined}
            />
            <TextInput
              label="Folder"
              isOptional
              placeholder="/Users/sam"
              labelTooltip="Logged paths start with this folder, such as /Users/sam; otherwise with the folder picked or dropped."
              value={folder}
              onChange={setFolder}
              status={
                prefix == null
                  ? {type: 'error', message: 'An absolute path, such as /Users/sam'}
                  : undefined
              }
            />
            <Tokenizer
              label="Tags"
              isOptional
              labelTooltip="Given to every file added, including those already in the store or unchanged since they were last added, as castle ingest --tag. Type a tag and press Enter; a tag may contain spaces."
              placeholder={tags.length === 0 ? 'Type a tag' : 'Add another'}
              searchSource={tagSource}
              value={tags}
              onChange={items => {
                // Tags that differ only in case or spacing are one.
                const distinct = distinctTags(items.map(i => i.label));
                setTags(items.filter(i => distinct.includes(i.label)));
              }}
              onChangeQuery={setTagQuery}
              hasCreate
              hasEntriesOnFocus
              emptySearchText="Type a new tag and press Enter"
              status={
                tagError != null
                  ? {type: 'error', message: tagError}
                  : isTagPending
                    ? {type: 'warning', message: 'Press Enter to add this tag'}
                    : undefined
              }
              width="100%"
            />
            <InfoCheckbox
              label="OCR new scans"
              info="Queues OCR of new PDFs without text, as castle ingest --ocr."
              value={isOcr}
              onChange={setOcr}
            />
            <InfoCheckbox
              label="Ingest previously removed content"
              info="As castle ingest --allow-removed. Otherwise files whose content was deleted from the store, here or by castle remove, are skipped."
              value={allowRemoved}
              onChange={setAllowRemoved}
            />
          </VStack>
        </LayoutContent>
      }
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            <Button label="Cancel" variant="secondary" onClick={onClose} />
            <Button
              label={selection.length > 0 ? `Add ${files(selection.length)}` : 'Add files'}
              variant="primary"
              isDisabled={!canStart}
              onClick={start}
            />
          </HStack>
        </LayoutFooter>
      }
    />
  );
}

function Progress({run, onClose}: {run: Run; onClose: () => void}) {
  const ingest = useIngest();
  if (ingest == null) return null;
  const running = isRunning(run);
  return (
    <Layout
      header={<DialogHeader title="Add files" subtitle={headline(run)} onOpenChange={onClose} />}
      content={
        <LayoutContent>
          <VStack gap={3}>
            {run.phase === 'checking' ? (
              <ProgressBar label="Checking" isIndeterminate />
            ) : (
              <ProgressBar label="Sent" value={percentOf(run)} hasValueLabel />
            )}
            <Text hasTabularNumbers>
              {count(run.finished)} of {files(run.toSend)} sent
              {run.bytes > 0 && `, ${bytes(run.sentBytes)} of ${bytes(run.bytes)}`}
            </Text>
            <Text color="secondary" hasTabularNumbers>
              {tally(run)}
            </Text>
            {tagLine(run) != null && <Text hasTabularNumbers>{tagLine(run)}</Text>}
            {run.removed > 0 && !run.options.allowRemoved && (
              <Text type="supporting" color="secondary">
                Content removed from the store before is skipped: tick “Ingest previously removed
                content” to add it again.
              </Text>
            )}
            {run.ocrQueued > 0 && (
              <Text type="supporting" color="secondary">
                {count(run.ocrQueued)} new {run.ocrQueued === 1 ? 'scan' : 'scans'} queued for OCR.
              </Text>
            )}
            {run.ocrErrors.map(e => (
              <Banner key={e} status="warning" title="Not OCRed" description={e} />
            ))}
            {run.stopError != null && (
              <Banner status="error" title="Stopped" description={run.stopError} />
            )}
            {run.failures.length > 0 && !running && (
              <VStack gap={1}>
                <Text weight="medium">Not added</Text>
                <List density="compact">
                  {run.failures.slice(0, FAILURES_SHOWN).map((f, i) => (
                    <ListItem
                      key={i}
                      label={run.options.prefix + f.entry.path}
                      description={<Text type="supporting">{f.error}</Text>}
                    />
                  ))}
                </List>
                {run.failures.length > FAILURES_SHOWN && (
                  <Text type="supporting" color="secondary">
                    and {count(run.failures.length - FAILURES_SHOWN)} more
                  </Text>
                )}
              </VStack>
            )}
          </VStack>
        </LayoutContent>
      }
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            {running ? (
              <Button label="Cancel uploads" variant="secondary" onClick={ingest.cancel} />
            ) : (
              <>
                {run.failures.length > 0 && (
                  <Button label="Retry failed" variant="secondary" onClick={ingest.retryFailed} />
                )}
                <Button label="Add more files" variant="secondary" onClick={ingest.dismiss} />
              </>
            )}
            <Button
              label="Close"
              variant="primary"
              tooltip={running ? 'Files keep being added' : undefined}
              onClick={onClose}
            />
          </HStack>
        </LayoutFooter>
      }
    />
  );
}

/**
 * While the dialog is closed: how adding files is going, and once it is
 * done, what it did, until put away.
 */
export function AddFilesBanner() {
  const ingest = useIngest();
  if (ingest == null || ingest.run == null || ingest.isDialogOpen) return null;
  const {run} = ingest;
  const running = isRunning(run);
  return (
    <Banner
      status={
        running ? 'info' : run.failures.length > 0 || run.phase === 'stopped' ? 'warning' : 'success'
      }
      title={running ? `${headline(run)} ${percentOf(run)}%` : `Add files: ${headline(run)}`}
      description={[tally(run), tagLine(run)].filter(s => s != null).join('. ')}
      isDismissable={!running}
      onDismiss={ingest.dismiss}
      collapsible={false}
      endContent={
        <HStack gap={2}>
          <Button label="Show" size="sm" variant="secondary" onClick={() => ingest.setDialogOpen(true)} />
          {running && <Button label="Cancel" size="sm" variant="ghost" onClick={ingest.cancel} />}
        </HStack>
      }
    />
  );
}
