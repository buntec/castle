import {useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {useLangs} from '../components/Ocr';
import {InfoCheckbox} from '../components/InfoCheckbox';
import {useFiling} from '../components/useFiling';
import {bytes} from '../format';
import {useIngest} from '../ingest';
import {useOcr} from '../ocr';
import {
  encodePages,
  papers,
  pdf as assemblePdf,
  qualities,
  type EncodedPage,
  type Paper,
  type Quality,
} from './pdf';
import {useSearchableScan} from './SearchableScan';
import {SuggestName} from './SuggestName';
import type {Page} from './pages';
import {
  destinations,
  saveScan,
  scanEntries,
  scanName,
  type Outcome,
  type SaveProgress,
} from './save';

// Choices for the whole batch, and a name for the document to save next.
export function useBatch(document: string | undefined, onBack: () => void) {
  const [open, setOpen] = useState(false);
  // Going back can put another document first. It gets a name of its own.
  const [names, setNames] = useState<Record<string, string>>({});
  const [paper, setPaper] = useState<Paper>('Auto');
  const [quality, setQuality] = useState<Quality>('High');
  const [keep, setKeep] = useState(false);
  const [searchable, setSearchable] = useState(false);
  const languages = useOcr()?.languages ?? null;
  const namingLanguages = useLangs(languages);
  const scanLanguages = useLangs(languages);
  const filing = useFiling('/Scans', open);
  return {
    open,
    name: (document && names[document]) ?? null,
    setName: (name: string) => {
      if (document) setNames((names) => ({...names, [document]: name}));
    },
    paper,
    setPaper,
    quality,
    setQuality,
    keep,
    setKeep,
    filing,
    namingLanguages,
    searchable,
    setSearchable,
    scanLanguages,
    show: () => setOpen(true),
    back: () => {
      setOpen(false);
      onBack();
    },
    // Stay open while documents of the same scan are left.
    saved: (more: boolean) => {
      setOpen(more);
      if (!more) setNames({});
      filing.nextDocument();
    },
  };
}

function usePdf(pages: Page[], paper: Paper, quality: Quality) {
  const [result, setResult] = useState<{images?: EncodedPage[]; error?: string}>({});
  const [page, setPage] = useState(1);
  const [attempt, setAttempt] = useState(0);
  useLayoutEffect(() => {
    const controller = new AbortController();
    const {signal} = controller;
    setResult({});
    encodePages(pages, quality, signal, setPage).then(
      (images) => {
        if (!signal.aborted) setResult({images});
      },
      (error: Error) => {
        if (!signal.aborted) setResult({error: error.message});
      },
    );
    return () => controller.abort();
  }, [pages, quality, attempt]);

  // Changing paper only changes the page boxes and drawing matrices.
  const document = useMemo(() => {
    if (!result.images) return {error: result.error};
    try {
      return {blob: assemblePdf(result.images, paper)};
    } catch {
      return {error: 'Could not assemble the PDF. Try saving fewer pages.'};
    }
  }, [result, paper]);
  return {...document, first: result.images?.[0], page, retry: () => setAttempt((n) => n + 1)};
}

// Mount with the document's ID as key, so nothing about one upload, its
// retries or its preview reaches the next document.
export function SaveScan({
  pages,
  number,
  total: count,
  receipt,
  batch,
  onSaved,
}: {
  pages: Page[];
  number: number;
  total: number;
  receipt?: string; // What the previous document was saved as.
  batch: ReturnType<typeof useBatch>;
  onSaved: (next: boolean, message: string) => void;
}) {
  const more = number < count;
  const title = count > 1 ? `Document ${number} of ${count}` : 'Save scan';
  const {filing, paper, quality, keep} = batch;
  const {options, info} = filing;
  const pdf = usePdf(pages, paper, quality);
  const ingest = useIngest();
  const ocr = useOcr();
  const [progress, setProgress] = useState<SaveProgress | null>(null);
  const [failure, setFailure] = useState<(Outcome & {total: number}) | null>(null);
  const locked = !!failure?.saved;
  const scan = useSearchableScan(
    pdf.blob,
    pages.length,
    batch.searchable,
    batch.setSearchable,
    batch.scanLanguages,
    locked,
  );
  const blob = failure?.saved?.entries[0].file ?? scan.blob;
  const controller = useRef<AbortController | null>(null);
  const form = useRef<HTMLElement>(null);
  const focusName = () => form.current?.querySelector('input')?.focus();
  useLayoutEffect(() => {
    if (batch.name == null) batch.setName(scanName());
    focusName();
    return () => controller.current?.abort();
  }, []);
  const originals = keep ? pages : [];
  const {paths, error} = destinations(batch.name ?? '', filing.prefix ?? '', originals);
  const total = originals.reduce((size, p) => size + p.original.size, blob?.size ?? 0);
  const ready = !!paths && !!blob && !!options && !filing.loading;

  async function save(next: boolean) {
    if (!ready || !paths || !options || !blob || controller.current) return;
    let entries;
    try {
      entries = failure?.saved
        ? failure.saved.entries.slice(0, paths.length)
        : scanEntries(paths, blob, pages);
    } catch {
      // The browser can refuse to create File objects, e.g. under memory pressure.
      setFailure({
        confirmed: 0,
        total: paths.length,
        ocr: '',
        errors: ['Could not prepare the files. Nothing sent. Retry or save fewer pages.'],
      });
      if (form.current) form.current.scrollTop = 0;
      return;
    }
    const upload = new AbortController();
    controller.current = upload;
    if (!locked) setFailure(null);
    filing.rememberDevice();
    const destination = batch.searchable ? {...options, ocr: false} : options;
    const result = await saveScan(entries, destination, upload.signal, setProgress, failure);
    if (!form.current) return;
    controller.current = null;
    setProgress(null);
    // A 401 from a background refresh would close the scanner, losing
    // the originals before the user can sign in again and retry.
    if (!result.signedOut) {
      if (result.confirmed) ingest?.refresh();
      if (result.ocr) ocr?.refresh();
    }
    if (result.errors.length) {
      setFailure({...result, total: entries.length});
      form.current.scrollTop = 0;
      return;
    }
    const extra = keep
      ? ` and ${pages.length} original capture${pages.length === 1 ? '' : 's'}`
      : '';
    onSaved(next, `Saved ${options.prefix}${paths[0]}${extra}. ${result.ocr}`);
  }

  const status = blob ? 'PDF ready' : pdf.blob ? scan.status : 'Preparing PDF';

  return (
    <Dialog
      isOpen
      aria-label={title}
      variant="fullscreen"
      padding={0}
      onOpenChange={(open) => {
        if (!open && !controller.current) batch.back();
      }}>
      <section
        style={{
          margin: 'auto',
          width: 'min(100vw, 36rem)',
          height: '100dvh',
          padding: 'var(--spacing-3)',
          display: 'grid',
          gridTemplateColumns: 'minmax(0, 1fr)',
          gridTemplateRows: 'auto minmax(0, 1fr) auto',
          gap: 'var(--spacing-3)',
        }}>
        <HStack hAlign="between" vAlign="center">
          <Button label="Back" isDisabled={!!progress} onClick={batch.back} />
          <Text weight="medium">{title}</Text>
          <Text>
            {pages.length} {pages.length === 1 ? 'page' : 'pages'}
          </Text>
        </HStack>
        <section
          ref={form}
          inert={!!progress}
          style={{overflow: 'auto', padding: 'var(--spacing-1)'}}>
          <VStack gap={3}>
            {receipt && <output style={{overflowWrap: 'anywhere'}}>{receipt}</output>}
            {failure && !progress && (
              <Banner
                status="error"
                role="alert"
                title={
                  failure.confirmed
                    ? `PDF saved · ${failure.confirmed - 1} of ${failure.total - 1} originals saved`
                    : locked
                      ? 'Could not reconfirm the saved PDF'
                      : 'PDF not confirmed'
                }
                description={[
                  failure.ocr,
                  ...failure.errors.slice(0, 5),
                  failure.errors.length > 5 ? `And ${failure.errors.length - 5} more errors.` : '',
                  locked
                    ? 'Retry uses the saved PDF and location. Go Back to start a separate save. Files already saved stay in the store.'
                    : 'Files already saved stay in the store.',
                ]
                  .filter(Boolean)
                  .join('\n')}
                collapsible={false}
              />
            )}
            <TextInput
              label="PDF name"
              isReadOnly={locked}
              value={batch.name ?? ''}
              onChange={batch.setName}
              autoComplete="off"
              labelTooltip="Castle adds .pdf if needed. Suggest name lets you send the top 40% of the first PDF page to Castle for in-memory OCR. Its language choices apply only to naming. Use a different name if this device and folder already have another document at that path."
              status={error ? {type: 'error', message: error} : undefined}
            />
            {!locked && !progress && (
              <SuggestName
                image={pdf.first}
                name={batch.name}
                choice={batch.namingLanguages}
                apply={batch.setName}
                focusName={focusName}
              />
            )}
            <section
              style={{
                display: 'grid',
                gridTemplateColumns: 'repeat(2, minmax(0, 1fr))',
                gap: 'var(--spacing-3)',
              }}>
              <Selector
                label="Paper size"
                isReadOnly={locked}
                value={paper}
                options={[...papers]}
                labelTooltip="Auto uses each page’s proportions with an A4 long edge. Fixed sizes fit the whole image, turning the paper for landscape pages."
                onChange={(value) => batch.setPaper(value as Paper)}
              />
              <Selector
                label="Quality"
                isReadOnly={locked}
                value={quality}
                options={Object.keys(qualities)}
                labelTooltip="JPEG quality in the PDF. Compact saves space but can blur fine print. All settings retain the rendered pixel dimensions."
                onChange={(value) => batch.setQuality(value as Quality)}
              />
            </section>
            {scan.fields}
            {!filing.loading && !info && (
              <Banner
                status="warning"
                title="Could not load the OCR default or free space. Check the OCR setting before saving."
              />
            )}
            {filing.fields(locked, batch.searchable)}
            <InfoCheckbox
              label="Keep original captures"
              value={keep}
              onChange={batch.setKeep}
              info="Also saves the full-resolution camera images as received from the browser, including areas outside your crops. These unedited images may be compressed and aren’t guaranteed sensor RAW."
            />
            {keep && paths && (
              <Text color="secondary" style={{overflowWrap: 'anywhere'}}>
                {filing.prefix}
                {paths[1]}
                {pages.length > 1 ? ' …' : ''}
              </Text>
            )}
            {info?.free_bytes != null && total > info.free_bytes && (
              <Banner status="warning" title={`Only ${bytes(info.free_bytes)} free in the store`} />
            )}
          </VStack>
        </section>
        <VStack gap={2}>
          <VisuallyHidden as="section">
            <output aria-live="polite" aria-atomic="true">
              {progress?.phase ?? (failure || pdf.error ? '' : status)}
            </output>
          </VisuallyHidden>
          {pdf.error ? (
            <Banner
              status="error"
              role="alert"
              title={`Page ${pdf.page} · ${pdf.error}`}
              endContent={<Button label="Retry PDF" onClick={pdf.retry} />}
            />
          ) : (
            <Text>
              {progress?.detail ||
                (blob
                  ? `PDF · ${bytes(blob.size)}${keep ? ' · ' + bytes(total) + ' total' : ''}`
                  : pdf.blob
                    ? status
                    : `Preparing page ${pdf.page} of ${pages.length}…`)}
            </Text>
          )}
          <HStack hAlign="end" wrap="wrap" gap={2}>
            {progress ? (
              <Button label="Cancel upload" onClick={() => controller.current?.abort()} />
            ) : (
              <>
                {!more && (
                  <Button
                    label="Save and scan next"
                    isDisabled={!ready}
                    onClick={() => void save(true)}
                  />
                )}
                <Button
                  label={failure ? 'Retry' : more ? 'Save and continue' : 'Save'}
                  variant="primary"
                  isDisabled={!ready}
                  onClick={() => void save(false)}
                />
              </>
            )}
          </HStack>
        </VStack>
      </section>
    </Dialog>
  );
}
