import {useLayoutEffect, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {InfoCheckbox} from '../components/InfoCheckbox';
import {LanguagePicker, type useLangs} from '../components/Ocr';
import {useOcr} from '../ocr';
import {recognize, type Preview} from './preview';

type Recognition = {preview?: Preview; error?: string; cancel?: () => void};

export function useSearchableScan(
  pdf: Blob | undefined,
  count: number,
  enabled: boolean,
  setEnabled: (enabled: boolean) => void,
  choice: ReturnType<typeof useLangs>,
  locked: boolean,
) {
  const languages = useOcr()?.languages;
  const [langs, setLangs] = choice;
  const lang = enabled && languages?.available && langs.length <= 8 ? langs.join('+') : '';
  const [attempt, setAttempt] = useState(0);
  const [{preview, error, cancel}, setResult] = useState<Recognition>({});

  // Pages, quality and paper determine the assembled Blob. Changing any of
  // them or the languages invalidates both the preview and the upload.
  useLayoutEffect(() => {
    if (locked) return;
    if (!pdf || !lang) {
      setResult({});
      return;
    }
    const controller = new AbortController();
    const {signal} = controller;
    setResult({
      cancel: () => {
        controller.abort();
        setResult({error: 'Recognition cancelled.'});
      },
    });
    // Coalesce rapid language changes and give a cancelled tool time to exit.
    const timer = setTimeout(() => {
      if (signal.aborted) return;
      recognize(pdf, lang, count, signal).then(
        (preview) => {
          if (!signal.aborted) setResult({preview});
        },
        (e: unknown) => {
          if (!signal.aborted)
            setResult({error: e instanceof Error ? e.message : 'Could not reach Castle.'});
        },
      );
    }, 300);
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [pdf, lang, count, attempt, locked]);

  const fields = (
    <>
      <InfoCheckbox
        label="Save as searchable PDF"
        value={enabled}
        onChange={setEnabled}
        isDisabled={locked || (!enabled && !languages?.available)}
        info="Sends the whole PDF to the computer running Castle before saving. It adds selectable text in memory and keeps nothing until you save. Applies to the rest of this batch until unticked."
      />
      {!languages?.available ? (
        <Text type="supporting" color="secondary">
          {languages?.error ?? 'Checking OCR tools and languages…'}
        </Text>
      ) : (
        enabled && (
          <VStack gap={2}>
            <LanguagePicker
              label="PDF languages"
              languages={languages}
              value={langs}
              onChange={setLangs}
              isDisabled={locked}
            />
            {langs.length > 8 && <Text>Pick up to eight languages</Text>}
            {cancel && (
              <HStack gap={2} vAlign="center">
                <Text>Recognizing text…</Text>
                <Button label="Cancel OCR" onClick={cancel} />
              </HStack>
            )}
            {error && (
              <Banner
                status="error"
                role="alert"
                title={error}
                collapsible={false}
                endContent={<Button label="Retry OCR" onClick={() => setAttempt((n) => n + 1)} />}
              />
            )}
            {preview && <RecognizedText preview={preview} />}
          </VStack>
        )
      )}
    </>
  );
  const status = cancel
    ? 'Recognizing text…'
    : error
      ? 'Recognition stopped'
      : 'Check OCR languages';
  return {fields, blob: enabled ? preview?.pdf : pdf, status};
}

function RecognizedText({preview}: {preview: Preview}) {
  return (
    <>
      <Text weight="medium">Recognized text</Text>
      {preview.emptyPages && (
        <Text>
          No text on {preview.emptyPages.includes(',') ? 'pages' : 'page'} {preview.emptyPages}
        </Text>
      )}
      <section
        aria-label="Recognized text"
        tabIndex={0}
        style={{
          maxHeight: '30dvh',
          overflow: 'auto',
          overflowWrap: 'anywhere',
          border: 'thin solid var(--color-border-emphasized)',
          borderRadius: 'var(--radius-element)',
          padding: 'var(--spacing-2)',
        }}>
        <VStack gap={3}>
          {preview.pages.map((page, i) => (
            <VStack key={i} gap={1}>
              <Text type="supporting" color="secondary">
                Page {i + 1}
              </Text>
              <Text style={{whiteSpace: 'pre-wrap'}}>{page.trimEnd() || 'No text'}</Text>
            </VStack>
          ))}
        </VStack>
      </section>
    </>
  );
}
