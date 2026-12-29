import {useEffect, useRef, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {DialogHeader} from '@astryxdesign/core/Dialog';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack, Layout, LayoutContent, LayoutFooter, VStack} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {List, ListItem} from '@astryxdesign/core/List';
import {MultiSelector} from '@astryxdesign/core/MultiSelector';
import {Section} from '@astryxdesign/core/Section';
import {Heading, Text} from '@astryxdesign/core/Text';
import {ApiError, isOcrPhoto, searchablePdf, SignedOut} from '../api';
import type {Blob, Hit, OcrLanguages, OcrReply} from '../api';
import {count} from '../format';
import {isActive, statusText, useOcr} from '../ocr';
import {InfoCheckbox} from './InfoCheckbox';

function messageOf(e: unknown): string {
  if (e instanceof ApiError && e.status === 503) {
    return 'The store is busy with another castle command. Try again when it has finished.';
  }
  return e instanceof Error ? e.message : String(e);
}

function files(n: number): string {
  return `${count(n)} ${n === 1 ? 'file' : 'files'}`;
}

/** The languages to OCR with: the default (`ocr.languages`) unless changed. */
export function useLangs(languages: OcrLanguages | null): [string[], (l: string[]) => void] {
  const [langs, setLangs] = useState<string[] | null>(null);
  // An empty default (none of `ocr.languages` installed) picks none.
  const fallback = languages?.default.split('+').filter(l => l !== '') ?? [];
  return [langs ?? fallback, setLangs];
}

export function LanguagePicker({
  label = 'Languages',
  languages,
  value,
  onChange,
  isDisabled,
}: {
  label?: string;
  languages: OcrLanguages;
  value: string[];
  onChange: (l: string[]) => void;
  isDisabled?: boolean;
}) {
  return (
    <MultiSelector
      label={label}
      size="sm"
      labelTooltip="Of the text, as tesseract has them installed"
      options={languages.languages}
      value={value}
      onChange={onChange}
      triggerDisplay="labels"
      hasSearch
      isDisabled={isDisabled}
      status={value.length === 0 ? {type: 'error', message: 'Pick at least one'} : undefined}
    />
  );
}

/** Export stays independent of OCR jobs, including when kept text exists. */
export function SearchablePdf({
  blob,
  onClose,
  onSignedOut,
}: {
  blob: Pick<Blob, 'hash' | 'name'>;
  onClose: () => void;
  onSignedOut: () => void;
}) {
  const languages = useOcr()?.languages;
  const [langs, setLangs] = useLangs(languages ?? null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [empty, setEmpty] = useState('');
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);

  async function download() {
    if (request.current) return;
    const abort = new AbortController();
    request.current = abort;
    setBusy(true);
    setError(null);
    setEmpty('');
    try {
      const {pdf, emptyPages} = await searchablePdf(blob.hash, langs.join('+'), abort.signal);
      if (abort.signal.aborted) return;
      const link = document.createElement('a');
      link.download = blob.name.replace(/\.pdf$/i, '') + '-searchable.pdf';
      const url = URL.createObjectURL(pdf);
      link.href = url;
      try {
        link.click();
      } finally {
        // Large downloads may start slowly on phones. The timer keeps
        // its own URL reference even when success closes the dialog.
        setTimeout(() => URL.revokeObjectURL(url), 40_000);
      }
      setEmpty(emptyPages);
      if (!emptyPages) onClose();
    } catch (e) {
      if (abort.signal.aborted) return;
      if (e instanceof SignedOut) onSignedOut();
      else setError(messageOf(e));
    } finally {
      if (request.current === abort) {
        request.current = null;
        setBusy(false);
      }
    }
  }

  return (
    <Layout
      header={
        <DialogHeader
          title="Export searchable PDF"
          subtitle={blob.name}
          onOpenChange={onClose}
          endContent={
            <InfoTip
              label="About searchable PDFs"
              content="Castle runs local OCR to position selectable text in a copy. The scan and saved OCR stay unchanged. Long scans can take several minutes. Closing this dialog cancels the export."
            />
          }
        />
      }
      content={
        <LayoutContent>
          <VStack gap={2}>
            {languages == null ? (
              <Text type="supporting">Checking OCR tools…</Text>
            ) : languages.available ? (
              <LanguagePicker
                languages={languages}
                value={langs}
                onChange={setLangs}
                isDisabled={busy}
              />
            ) : (
              <Banner
                status="error"
                title="OCR unavailable"
                description={languages.error ?? undefined}
              />
            )}
            <output aria-live="polite">{busy ? 'Preparing searchable PDF…' : ''}</output>
            {error != null && (
              <Banner status="error" title="Could not export PDF" description={error} />
            )}
            {empty && (
              <Banner
                status="warning"
                title="Some text may be missing"
                description={
                  empty.includes(',')
                    ? `No text was recognized on pages ${empty}.`
                    : `No text was recognized on page ${empty}.`
                }
              />
            )}
          </VStack>
        </LayoutContent>
      }
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            <Button label={busy ? 'Cancel export' : 'Close'} onClick={onClose} />
            {languages?.available && (
              <Button
                label="Download copy"
                variant="primary"
                onClick={download}
                isDisabled={busy || langs.length === 0}
              />
            )}
          </HStack>
        </LayoutFooter>
      }
    />
  );
}

/**
 * OCR in a file's details: a scanned PDF or a photo never OCRed can be,
 * once. Shows how its job is doing; the details load again when it is done.
 */
export function OcrSection({blob, onSignedOut}: {blob: Blob; onSignedOut: () => void}) {
  const ocr = useOcr();
  const [langs, setLangs] = useLangs(ocr?.languages ?? null);
  const [isStarting, setIsStarting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (ocr == null || blob.ocr == null) return null;

  const what = blob.ocr.source === 'pdf' ? 'this scan' : 'this photo';
  let body;
  // Said in a tip by the heading while OCR is offered.
  let about: string | null = null;
  if (blob.ocr.kept) {
    if (blob.text != null) return null;
    body = (
      <Text type="supporting" color="secondary">
        Saved OCR found no text in {what}.
      </Text>
    );
  } else {
    const job = ocr.jobFor(blob.hash);
    const languages = ocr.languages;
    const start = () => {
      setIsStarting(true);
      setError(null);
      ocr
        .start([blob.hash], langs.join('+'), true)
        .then(reply => {
          if (reply.jobs.length === 0) setError(reply.errors[0]?.error ?? 'Not queued');
        })
        .catch((e: unknown) => {
          if (e instanceof SignedOut) onSignedOut();
          else setError(messageOf(e));
        })
        .finally(() => setIsStarting(false));
    };
    if (job != null && isActive(job.status)) {
      body = (
        <HStack gap={2} vAlign="center">
          <Text>
            {job.status === 'running' ? 'Reading the text…' : 'Waiting for other OCR to finish…'}
          </Text>
          <Button
            label="Cancel"
            size="sm"
            variant="secondary"
            onClick={() => {
              ocr.cancel(job.id).catch((e: unknown) => {
                if (e instanceof SignedOut) onSignedOut();
                else setError(messageOf(e));
              });
            }}
          />
        </HStack>
      );
    } else if (languages == null) {
      body = <Text type="supporting">Asking what OCR can do…</Text>;
    } else if (!languages.available) {
      body = (
        <Text type="supporting" color="secondary">
          OCR is not available: {languages.error}
        </Text>
      );
    } else {
      about = `${
        blob.ocr.source === 'pdf'
          ? 'This PDF has no text layer, probably a scan. OCR reads its text and makes it searchable.'
          : 'If this photo shows a document, OCR reads its text and makes it searchable.'
      } Castle saves OCR text only once.`;
      body = (
        <VStack gap={2}>
          {job != null && (job.status === 'failed' || job.status === 'cancelled') && (
            <Banner status={job.status === 'failed' ? 'error' : 'info'} title={statusText(job)} />
          )}
          <LanguagePicker languages={languages} value={langs} onChange={setLangs} />
          <HStack gap={2}>
            <Button
              label="OCR"
              size="sm"
              variant="primary"
              isLoading={isStarting}
              isDisabled={langs.length === 0}
              onClick={start}
            />
          </HStack>
        </VStack>
      );
    }
    if (error != null) {
      body = (
        <VStack gap={2}>
          {body}
          <Banner status="error" title="Not OCRed" description={error} />
        </VStack>
      );
    }
  }

  return (
    <Section variant="transparent" padding={4} dividers={['top']}>
      <VStack gap={2}>
        <HStack gap={1} vAlign="center">
          <Heading level={3}>OCR</Heading>
          {about != null && <InfoTip label="About OCR" content={about} />}
        </HStack>
        {body}
      </VStack>
    </Section>
  );
}

/** What was queued, as BulkActions shows it. */
export type OcrOutcome = {reply: OcrReply; files: number};

/** OCR the selected files: scans, and photos if asked for. */
export function OcrForm({
  selected,
  elsewhere,
  isSaving,
  onSavingChange,
  onClose,
  onDone,
  onSignedOut,
}: {
  selected: Pick<Hit, 'hash' | 'mime'>[];
  /** Those (hashes) also ingested from paths outside the selection. */
  elsewhere?: ReadonlySet<string>;
  isSaving: boolean;
  onSavingChange: (isSaving: boolean) => void;
  onClose: () => void;
  onDone: (outcome: OcrOutcome) => void;
  onSignedOut: () => void;
}) {
  const ocr = useOcr();
  const [langs, setLangs] = useLangs(ocr?.languages ?? null);
  const [images, setImages] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const n = selected.length;
  const pdfs = selected.filter(h => h.mime === 'application/pdf').length;
  const photos = selected.filter(h => isOcrPhoto(h.mime)).length;
  const languages = ocr?.languages ?? null;
  const asked = pdfs + (images ? photos : 0);
  // Only the files OCR is asked for: the others stay as they are.
  const isAsked = (h: Pick<Hit, 'hash' | 'mime'>) => h.mime === 'application/pdf' || (images && isOcrPhoto(h.mime));
  const askedElsewhere =
    elsewhere == null ? 0 : selected.filter(h => isAsked(h) && elsewhere.has(h.hash)).length;

  const save = () => {
    if (ocr == null || isSaving || asked === 0 || langs.length === 0) return;
    onSavingChange(true);
    setError(null);
    ocr
      .start(
        selected.map(h => h.hash),
        langs.join('+'),
        images,
      )
      .then(reply => onDone({reply, files: n}))
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut();
        else setError(messageOf(e));
      })
      .finally(() => onSavingChange(false));
  };

  return (
    <Layout
      header={
        <DialogHeader
          title="OCR"
          subtitle={
            askedElsewhere > 0
              ? `${files(n)} · ${count(askedElsewhere)} to OCR also elsewhere`
              : files(n)
          }
          endContent={
            <InfoTip
              label="About OCR"
              content={`Reads the text of scanned PDFs, and of photos of documents if included, and makes it searchable. Only files never OCRed are: PDFs with a text layer and files OCRed before are skipped. Runs in the background, a file or two at a time.${
                askedElsewhere > 0
                  ? ' The text belongs to the content, not to a path: files to OCR that were also ingested from paths outside the selection become searchable there too.'
                  : ''
              }`}
            />
          }
          onOpenChange={isSaving ? undefined : onClose}
        />
      }
      content={
        <LayoutContent>
          <VStack gap={3}>
            {languages == null ? (
              <Text type="supporting">Asking what OCR can do…</Text>
            ) : !languages.available ? (
              <Banner status="error" title="OCR is not available" description={languages.error ?? undefined} />
            ) : (
              <LanguagePicker
                languages={languages}
                value={langs}
                onChange={setLangs}
                isDisabled={isSaving}
              />
            )}
            {photos > 0 && (
              <InfoCheckbox
                label={`Include ${count(photos)} ${photos === 1 ? 'photo' : 'photos'}`}
                info="Photos are OCRed only when asked for: most show no text."
                value={images}
                onChange={setImages}
                isDisabled={isSaving}
              />
            )}
            {asked === 0 && (
              <Text type="supporting" color="secondary">
                {photos > 0
                  ? 'No PDFs are selected; include the photos to OCR them.'
                  : 'None of the selected files is a PDF or a photo.'}
              </Text>
            )}
            {error != null && <Banner status="error" title="Not queued" description={error} />}
          </VStack>
        </LayoutContent>
      }
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            <Button label="Cancel" variant="secondary" isDisabled={isSaving} onClick={onClose} />
            <Button
              label="Start OCR"
              variant="primary"
              isDisabled={asked === 0 || langs.length === 0 || languages?.available !== true}
              isLoading={isSaving}
              onClick={save}
            />
          </HStack>
        </LayoutFooter>
      }
    />
  );
}

/** Jobs shown at most; the rest are counted. */
const JOBS_SHOWN = 50;

/**
 * The server's OCR jobs, while any wait or run and after, until put away:
 * what each is doing, and Cancel.
 */
export function OcrJobList({
  onSelect,
  onSignedOut,
}: {
  onSelect: (hash: string) => void;
  onSignedOut: () => void;
}) {
  const ocr = useOcr();
  /** Jobs up to this id are put away. */
  const [hiddenUpTo, setHiddenUpTo] = useState(0);
  const [error, setError] = useState<string | null>(null);
  if (ocr == null) return null;
  const jobs = ocr.jobs.filter(j => j.id > hiddenUpTo);
  if (jobs.length === 0) return null;

  const running = jobs.filter(j => j.status === 'running').length;
  const waiting = jobs.filter(j => j.status === 'queued').length;
  const done = jobs.filter(j => j.status === 'done' || j.status === 'no_text').length;
  const failed = jobs.filter(j => j.status === 'failed').length;
  const parts = [
    running > 0 ? `${count(running)} running` : null,
    waiting > 0 ? `${count(waiting)} waiting` : null,
    done > 0 ? `${count(done)} done` : null,
    failed > 0 ? `${count(failed)} failed` : null,
  ].filter(p => p != null);
  const isBusy = running + waiting > 0;
  const fail = (e: unknown) => {
    if (e instanceof SignedOut) onSignedOut();
    else setError(messageOf(e));
  };
  // Newest first: what was just started is on top.
  const shown = [...jobs].reverse().slice(0, JOBS_SHOWN);

  return (
    <Banner
      status={isBusy ? 'info' : failed > 0 ? 'warning' : 'success'}
      title={`OCR: ${parts.join(', ') || 'cancelled'}`}
      description={error ?? undefined}
      isDismissable={!isBusy}
      onDismiss={() => {
        setHiddenUpTo(Math.max(...jobs.map(j => j.id)));
        setError(null);
      }}
      endContent={
        waiting > 0 && (
          <Button
            label="Cancel waiting"
            size="sm"
            variant="secondary"
            onClick={() => {
              ocr.cancelWaiting().catch(fail);
            }}
          />
        )
      }>
      <VStack gap={1}>
        <List density="compact">
          {shown.map(j => (
            <ListItem
              key={j.id}
              label={<Link onClick={() => onSelect(j.hash)}>{j.name}</Link>}
              description={<Text type="supporting">{statusText(j)}</Text>}
              endContent={
                isActive(j.status) ? (
                  <Button
                    label="Cancel"
                    size="sm"
                    variant="ghost"
                    onClick={() => {
                      ocr.cancel(j.id).catch(fail);
                    }}
                  />
                ) : undefined
              }
            />
          ))}
        </List>
        {jobs.length > JOBS_SHOWN && (
          <Text type="supporting" color="secondary">
            and {count(jobs.length - JOBS_SHOWN)} more
          </Text>
        )}
      </VStack>
    </Banner>
  );
}
