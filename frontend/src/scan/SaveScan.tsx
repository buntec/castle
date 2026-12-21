import {useLayoutEffect, useRef, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {InfoCheckbox} from '../components/InfoCheckbox';
import {useFiling} from '../components/useFiling';
import {bytes} from '../format';
import {useIngest} from '../ingest';
import {useOcr} from '../ocr';
import {buildPdf, papers, qualities, type Paper, type Quality} from './pdf';
import type {Page} from './pages';
import {destinations, saveScan, scanEntries, scanName, type Outcome} from './save';

export function useBatch(onBack: () => void) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState<string | null>(null);
  const [paper, setPaper] = useState<Paper>('Auto');
  const [quality, setQuality] = useState<Quality>('High');
  const [keep, setKeep] = useState(false);
  const filing = useFiling('/Scans', open);
  return {
    open,
    name,
    setName,
    paper,
    setPaper,
    quality,
    setQuality,
    keep,
    setKeep,
    filing,
    show: () => {
      if (name == null) setName(scanName());
      setOpen(true);
    },
    back: () => {
      setOpen(false);
      onBack();
    },
    reset: () => {
      setOpen(false);
      setName(null);
      filing.nextDocument();
    },
  };
}

function usePdf(pages: Page[], paper: Paper, quality: Quality) {
  const [result, setResult] = useState<{blob?: Blob; error?: string}>({});
  const [page, setPage] = useState(1);
  const [attempt, setAttempt] = useState(0);
  useLayoutEffect(() => {
    const controller = new AbortController();
    const {signal} = controller;
    setResult({});
    buildPdf(pages, paper, quality, signal, setPage).then(
      (blob) => {
        if (!signal.aborted) setResult({blob});
      },
      (error: Error) => {
        if (!signal.aborted) setResult({error: error.message});
      },
    );
    return () => controller.abort();
  }, [pages, paper, quality, attempt]);
  return {...result, page, retry: () => setAttempt((n) => n + 1)};
}

export function SaveScan({
  pages,
  batch,
  onSaved,
}: {
  pages: Page[];
  batch: ReturnType<typeof useBatch>;
  onSaved: (next: boolean, message: string) => void;
}) {
  const {filing, paper, quality, keep} = batch;
  const {options, info} = filing;
  const pdf = usePdf(pages, paper, quality);
  const ingest = useIngest();
  const ocr = useOcr();
  const [progress, setProgress] = useState('');
  const [failure, setFailure] = useState<(Outcome & {total: number}) | null>(null);
  const controller = useRef<AbortController | null>(null);
  const form = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    form.current?.querySelector('input')?.focus();
    return () => controller.current?.abort();
  }, []);
  const originals = keep ? pages : [];
  const {paths, error} = destinations(batch.name ?? '', filing.prefix ?? '', originals);
  const total = originals.reduce((size, p) => size + p.original.size, pdf.blob?.size ?? 0);
  const ready = !!paths && !!pdf.blob && !!options && !filing.loading;

  async function save(next: boolean) {
    if (!ready || !paths || !options || !pdf.blob || controller.current) return;
    const entries = scanEntries(paths, pdf.blob, pages);
    const upload = new AbortController();
    controller.current = upload;
    setFailure(null);
    filing.rememberDevice();
    const result = await saveScan(entries, options, upload.signal, setProgress);
    if (!form.current) return;
    controller.current = null;
    setProgress('');
    if (result.confirmed) ingest?.refresh();
    if (result.ocr) ocr?.refresh();
    if (result.errors.length) {
      setFailure({...result, total: entries.length});
      form.current.scrollTop = 0;
      return;
    }
    batch.reset();
    const extra = keep
      ? ` and ${pages.length} original capture${pages.length === 1 ? '' : 's'}`
      : '';
    onSaved(next, `Saved ${options.prefix}${paths[0]}${extra}. ${result.ocr}`);
  }

  return (
    <Dialog
      isOpen
      aria-label="Save scan"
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
          <Text weight="medium">Save scan</Text>
          <Text>
            {pages.length} {pages.length === 1 ? 'page' : 'pages'}
          </Text>
        </HStack>
        <section
          ref={form}
          inert={!!progress}
          style={{overflow: 'auto', padding: 'var(--spacing-1)'}}>
          <VStack gap={3}>
            {failure && (
              <Banner
                status="error"
                title={
                  failure.confirmed
                    ? `PDF saved · ${failure.confirmed - 1} of ${failure.total - 1} originals saved`
                    : 'PDF not confirmed'
                }
                description={[
                  failure.ocr,
                  ...failure.errors.slice(0, 5),
                  failure.errors.length > 5 ? `And ${failure.errors.length - 5} more errors.` : '',
                  'Files already saved stay in the store.',
                ]
                  .filter(Boolean)
                  .join('\n')}
                collapsible={false}
              />
            )}
            <TextInput
              label="PDF name"
              value={batch.name ?? ''}
              onChange={batch.setName}
              autoComplete="off"
              labelTooltip="Castle adds .pdf if needed. Use a different name if this device and folder already have another document at that path."
              status={error ? {type: 'error', message: error} : undefined}
            />
            <section
              style={{
                display: 'grid',
                gridTemplateColumns: 'repeat(2, minmax(0, 1fr))',
                gap: 'var(--spacing-3)',
              }}>
              <Selector
                label="Paper size"
                value={paper}
                options={[...papers]}
                labelTooltip="Auto uses each page’s proportions with an A4 long edge. Fixed sizes fit the whole image, turning the paper for landscape pages."
                onChange={(value) => batch.setPaper(value as Paper)}
              />
              <Selector
                label="Quality"
                value={quality}
                options={Object.keys(qualities)}
                labelTooltip="JPEG quality in the PDF. Compact saves space but can blur fine print. All settings retain the rendered pixel dimensions."
                onChange={(value) => batch.setQuality(value as Quality)}
              />
            </section>
            {!filing.loading && !info && (
              <Banner
                status="warning"
                title="Could not load the OCR default or free space. Check the OCR setting before saving."
              />
            )}
            {filing.fields}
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
          {pdf.error ? (
            <Banner
              status="error"
              title={`Page ${pdf.page} · ${pdf.error}`}
              endContent={<Button label="Retry PDF" onClick={pdf.retry} />}
            />
          ) : (
            <output>
              {progress ||
                (pdf.blob
                  ? `PDF · ${bytes(pdf.blob.size)}${keep ? ' · ' + bytes(total) + ' total' : ''}`
                  : `Preparing page ${pdf.page} of ${pages.length}…`)}
            </output>
          )}
          <HStack hAlign="end" wrap="wrap" gap={2}>
            {progress ? (
              <Button label="Cancel upload" onClick={() => controller.current?.abort()} />
            ) : (
              <>
                <Button
                  label="Save and scan next"
                  isDisabled={!ready}
                  onClick={() => void save(true)}
                />
                <Button
                  label={failure ? 'Retry' : 'Save'}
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
