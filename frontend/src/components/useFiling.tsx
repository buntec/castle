import {useEffect, useState} from 'react';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Tokenizer} from '@astryxdesign/core/Tokenizer';
import {SignedOut, ingestInfo} from '../api';
import type {IngestInfo} from '../api';
import {deviceProblem, folderPrefix} from '../ingestFiles';
import {readStored, writeStored} from '../storage';
import {distinctTags, tagProblem} from '../tags';
import {tagSource} from '../tagSource';
import type {TagItem} from '../tagSource';
import {InfoCheckbox} from './InfoCheckbox';

/** The device name last used, a UI preference like the theme. */
const DEVICE_KEY = 'castle-ingest-device';
const DEFAULT_DEVICE = 'web';

/** Shared filing choices. The scanner keeps these mounted across a batch. */
export function useFiling(initialFolder: string, active: boolean, onSignedOut?: () => void) {
  const [loading, setLoading] = useState(true);
  const [info, setInfo] = useState<IngestInfo | null>(null);
  const [device, setDevice] = useState(() => readStored(DEVICE_KEY) ?? DEFAULT_DEVICE);
  const [folder, setFolder] = useState(initialFolder);
  const [ocr, setOcr] = useState<boolean | null>(null);
  const [allowRemoved, setAllowRemoved] = useState(false);
  // Not remembered, unlike the device: old tags are not given by mistake.
  const [tags, setTags] = useState<TagItem[]>([]);
  // Typed, not yet confirmed with Enter: not a tag yet, and not to be lost.
  const [tagQuery, setTagQuery] = useState('');
  const [documents, setDocuments] = useState(0);

  useEffect(() => {
    if (!active) {
      // Leaving Save ends this attempt. Back can lead to different pages.
      setAllowRemoved(false);
      setTagQuery('');
      return;
    }
    setLoading(true);
    const abort = new AbortController();
    ingestInfo(abort.signal)
      .then(setInfo)
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut?.();
        // Otherwise: no free space known, OCR off; the upload says the rest.
      })
      .finally(() => {
        if (!abort.signal.aborted) setLoading(false);
      });
    return () => abort.abort();
  }, [active, onSignedOut, documents]);

  const deviceError = deviceProblem(device);
  const prefix = folderPrefix(folder);
  const isOcr = ocr ?? info?.ocr_on_ingest ?? false;
  const tagNames = distinctTags(tags.map(t => t.label));
  const tagError = tagNames.map(tagProblem).find(p => p != null) ?? null;
  const isTagPending = tagQuery.trim() !== '';
  const options =
    deviceError == null && prefix != null && tagError == null && !isTagPending
      ? {device, prefix, allowRemoved, ocr: isOcr, tags: tagNames}
      : null;
  const fields = (lockDestination = false, searchable = false) => (
    <>
      <TextInput
        isReadOnly={lockDestination}
        autoComplete="off"
        label="Device"
        labelTooltip="Logged as where the files come from, as castle ingest --device. Shown at the top of the Folders view."
        value={device}
        onChange={setDevice}
        status={deviceError != null ? {type: 'error', message: deviceError} : undefined}
      />
      <TextInput
        isReadOnly={lockDestination}
        autoComplete="off"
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
        label={searchable ? 'OCR new scans (off for this PDF)' : 'OCR new scans'}
        info={searchable
          ? 'The PDF already includes its text. Your setting for image-only PDFs stays the same.'
          : 'Queues OCR of new PDFs without text, as castle ingest --ocr.'}
        isDisabled={searchable}
        value={!searchable && isOcr}
        onChange={setOcr}
      />
      <InfoCheckbox
        label="Ingest previously removed content"
        info="As castle ingest --allow-removed. Otherwise files whose content was deleted from the store, here or by castle remove, are skipped."
        value={allowRemoved}
        onChange={setAllowRemoved}
      />
    </>
  );
  return {
    fields,
    loading,
    prefix,
    info,
    options,
    rememberDevice: () => writeStored(DEVICE_KEY, device),
    nextDocument: () => {
      setOcr(isOcr);
      setAllowRemoved(false);
      setDocuments(n => n + 1); // Reload the free space.
    },
  };
}
