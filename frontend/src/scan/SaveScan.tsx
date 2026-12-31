import {useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {useMediaQuery} from '@astryxdesign/core/hooks';
import {TextInput} from '@astryxdesign/core/TextInput';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {useLangs} from '../components/Ocr';
import {COMPACT_QUERY} from '../components/DetailFrame';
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
import {PageThumbnails, ScanPreview} from './ScanPreview';
import {useSearchableScan} from './SearchableScan';
import {SuggestName} from './SuggestName';
import type {Page} from './pages';
import type {Size} from './geometry';
import {sheets, type Fit} from './sheets';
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
  const [fit, setFit] = useState<Fit>('page');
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
    fit,
    setFit,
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
  const [images, setImages] = useState<EncodedPage[]>([]);
  const [error, setError] = useState('');
  const [sizes, setSizes] = useState<Size[]>([]);
  const [attempt, setAttempt] = useState(0);
  useLayoutEffect(() => {
    const controller = new AbortController();
    const {signal} = controller;
    setImages([]);
    setError('');
    let count = 0;
    encodePages(pages, quality, signal, (image) => {
      const i = count++;
      const {width, height} = image; // Without keeping an old image alive.
      setImages((images) => [...images, image]);
      setSizes((sizes) => Object.assign([...sizes], {[i]: {width, height}}));
    }).catch((error: Error) => {
      if (!signal.aborted) setError(error.message);
    });
    return () => controller.abort();
  }, [pages, quality, attempt]);

  // Changing paper only changes the page boxes and drawing matrices.
  const document = useMemo(() => {
    if (error || images.length < pages.length) return {error};
    try {
      return {blob: assemblePdf(images, paper)};
    } catch {
      return {error: 'Could not assemble the PDF. Try saving fewer pages.'};
    }
  }, [images, error, pages, paper]);
  return {
    ...document,
    first: images[0],
    page: Math.min(images.length + 1, pages.length), // The one being encoded.
    sheets: useMemo(() => sheets(pages, images, sizes), [pages, images, sizes]),
    retry: () => setAttempt((n) => n + 1),
  };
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
  const compact = useMediaQuery(COMPACT_QUERY);
  // Without room beside the form, the pages open full screen.
  const [viewer, setViewer] = useState({isOpen: false, page: 0, visit: 0});
  const closeViewer = () => setViewer((viewer) => ({...viewer, isOpen: false}));
  useEffect(() => {
    if (!compact) closeViewer();
  }, [compact]);
  const focusName = () => form.current?.querySelector('input')?.focus();
  useLayoutEffect(() => {
    if (batch.name == null) batch.setName(scanName());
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
    // Signed out, there is nothing to refresh until the user signs in again.
    if (!result.signedOut) {
      if (result.confirmed) ingest?.refresh();
      if (result.ocr) ocr?.refresh();
    }
    if (result.errors.length) {
      setFailure({...result, total: entries.length});
      closeViewer(); // It would cover the error.
      form.current.scrollTop = 0;
      return;
    }
    const extra = keep
      ? ` and ${pages.length} original capture${pages.length === 1 ? '' : 's'}`
      : '';
    onSaved(next, `Saved ${options.prefix}${paths[0]}${extra}. ${result.ocr}`);
  }

  const status = blob ? 'PDF ready' : pdf.blob ? scan.status : 'Preparing PDF';

  const pageCount = `${pages.length} ${pages.length === 1 ? 'page' : 'pages'}`;
  const sheetProps = {sheets: pdf.sheets, paper, failed: !!pdf.error};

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
          height: '100dvh',
          display: 'grid',
          justifyContent: 'center',
          gridTemplateColumns: compact ? 'minmax(0, 36rem)' : 'minmax(0, 1fr) 28rem',
          gridTemplateRows: 'minmax(0, 1fr)',
        }}>
        {!compact && <ScanPreview {...sheetProps} fit={batch.fit} onFit={batch.setFit} />}
        {/* The form stays mounted when the window changes, with what was typed. */}
        <section
          style={{
            padding: 'var(--spacing-3)',
            display: 'grid',
            gridTemplateColumns: 'minmax(0, 1fr)',
            gridTemplateRows: 'auto minmax(0, 1fr) auto',
            gap: 'var(--spacing-3)',
            borderInlineStart: compact ? undefined : 'thin solid var(--color-border)',
          }}>
          <HStack hAlign="between" vAlign="center">
            <Button label="Back" isDisabled={!!progress} onClick={batch.back} />
            <Text weight="medium">{title}</Text>
            <Text>{pageCount}</Text>
          </HStack>
          <section
            ref={form}
            style={{
              overflow: 'auto',
              padding: 'var(--spacing-1)',
              display: 'grid',
              gridTemplateColumns: 'minmax(0, 1fr)',
              // Or a short window squeezes the thumbnails, as they scroll.
              gridAutoRows: 'max-content',
              gap: 'var(--spacing-3)',
            }}>
            {compact && (
              <PageThumbnails
                {...sheetProps}
                onOpen={(page) => setViewer(({visit}) => ({isOpen: true, page, visit: visit + 1}))}
              />
            )}
            <section inert={!!progress}>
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
                      failure.errors.length > 5
                        ? `And ${failure.errors.length - 5} more errors.`
                        : '',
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
                  hasAutoFocus
                  autoComplete="off"
                  labelTooltip="Castle adds .pdf if needed. Suggest name lets you send the top 40% of the first PDF page to Castle for in-memory OCR. Its language choices apply only to naming. Use a different name if this device and folder already have another document at that path."
                  status={error && batch.name != null ? {type: 'error', message: error} : undefined}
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
                  <Banner
                    status="warning"
                    title={`Only ${bytes(info.free_bytes)} free in the store`}
                  />
                )}
              </VStack>
            </section>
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
      </section>
      <Dialog
        isOpen={compact && viewer.isOpen}
        aria-label="PDF pages"
        variant="fullscreen"
        padding={0}
        onOpenChange={(open) => !open && closeViewer()}>
        {compact && viewer.visit > 0 && (
          <section
            style={{
              height: '100dvh',
              display: 'grid',
              gridTemplateColumns: 'minmax(0, 1fr)',
              gridTemplateRows: 'auto minmax(0, 1fr)',
            }}>
            <HStack hAlign="between" vAlign="center" style={{padding: 'var(--spacing-3)'}}>
              <Text>{pageCount}</Text>
              <Button label="Done" variant="primary" onClick={closeViewer} />
            </HStack>
            <ScanPreview
              key={viewer.visit}
              start={viewer.page}
              {...sheetProps}
              fit={batch.fit}
              onFit={batch.setFit}
            />
          </section>
        )}
      </Dialog>
    </Dialog>
  );
}
