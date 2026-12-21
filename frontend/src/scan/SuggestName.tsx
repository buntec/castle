import {useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {errorMessage} from '../api';
import {LanguagePicker, type useLangs} from '../components/Ocr';
import {useOcr} from '../ocr';
import {suggestedName} from './naming';
import type {EncodedPage} from './pdf';

// Crop in the reviewed orientation before sending anything. Never fall
// back to uploading the full image if decoding or re-encoding fails.
async function header({blob, width, height}: EncodedPage, signal: AbortSignal) {
  const rows = Math.floor(height * 0.4);
  const bitmap = await createImageBitmap(blob, 0, 0, width, rows);
  const canvas = document.createElement('canvas');
  try {
    try {
      signal.throwIfAborted();
      const scale = Math.min(1, 4000 / Math.max(width, height));
      canvas.width = Math.floor(width * scale);
      canvas.height = Math.floor(rows * scale);
      canvas.getContext('2d')!.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    } finally {
      bitmap.close();
    }
    const jpeg = await new Promise<Blob | null>((resolve) =>
      canvas.toBlob(resolve, 'image/jpeg', 0.94),
    );
    if (jpeg?.type !== 'image/jpeg') throw new Error();
    return jpeg;
  } finally {
    canvas.width = canvas.height = 0;
  }
}

type Result = {suggestion: string} | {message: string};

export function SuggestName({
  image,
  name,
  choice,
  apply,
  focusName,
}: {
  image?: EncodedPage;
  name: string | null;
  choice: ReturnType<typeof useLangs>;
  apply: (value: string) => void;
  focusName: () => void;
}) {
  const languages = useOcr()?.languages ?? null;
  const [langs, setLangs] = choice;
  const lang = langs.join('+');
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<Result>();
  const request = useRef<AbortController | null>(null);
  const suggest = useRef<HTMLButtonElement>(null);
  const picker = useRef<HTMLElement>(null);
  const canRead = !!image && !!lang && langs.length <= 8;
  const readButton = useRef<HTMLButtonElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const restore = useRef<'name' | 'suggest' | null>(null);

  useLayoutEffect(() => {
    if (open) {
      // Astryx keeps disabled buttons focusable. Start at the picker when
      // a language still needs choosing or the page is still rendering.
      const target = canRead
        ? readButton.current
        : picker.current?.querySelector<HTMLElement>('[aria-haspopup="listbox"]');
      (target ?? cancel.current)?.focus();
    } else if (restore.current === 'name') focusName();
    else if (restore.current === 'suggest') suggest.current?.focus();
    restore.current = null;
  }, [open]);

  useLayoutEffect(() => {
    setResult(undefined);
    setBusy(false);
    return () => request.current?.abort();
  }, [image, name, lang, open]);

  async function read() {
    if (!image || !canRead || busy) return;
    const controller = new AbortController();
    request.current = controller;
    const {signal} = controller;
    setBusy(true);
    setResult(undefined);
    let result: Result;
    let message = 'Could not prepare the header. Try again.';
    try {
      const body = await header(image, signal);
      signal.throwIfAborted();
      message = 'Could not reach Castle. Check your connection and try again.';
      const response = await fetch('/api/ocr/scan-header?' + new URLSearchParams({lang}), {
        method: 'POST',
        body,
        signal,
        cache: 'no-store',
      });
      if (response.ok) {
        const suggestion = suggestedName(await response.json(), langs);
        result = suggestion ? {suggestion} : {message: 'No reliable name available'};
      } else if (response.status === 503) {
        result = {message: 'OCR unavailable or busy. Try again in a moment.'};
      } else if (response.status === 401) {
        result = {message: 'Sign in to Castle in another tab, then try again.'};
      } else {
        result = {message: (await errorMessage(response)) || 'Could not read the header.'};
      }
    } catch {
      result = {message};
    }
    if (!signal.aborted) {
      setResult(result);
      setBusy(false);
    }
  }

  if (!open)
    return (
      <HStack>
        <Button ref={suggest} label="Suggest name" onClick={() => setOpen(true)} />
      </HStack>
    );
  return (
    <>
      {languages?.languages.length ? (
        <section ref={picker}>
          <LanguagePicker languages={languages} value={langs} onChange={setLangs} />
        </section>
      ) : (
        <Text>OCR languages unavailable</Text>
      )}
      <HStack gap={2} wrap="wrap">
        <Button
          ref={readButton}
          label="Read header on Castle"
          isDisabled={!canRead}
          isLoading={busy}
          onClick={() => void read()}
        />
        <Button
          ref={cancel}
          label="Cancel"
          onClick={() => {
            restore.current = 'suggest';
            setOpen(false);
          }}
        />
      </HStack>
      <output aria-live="polite" style={{overflowWrap: 'anywhere'}}>
        {langs.length > 8
          ? 'Pick up to eight languages'
          : busy
            ? 'Reading header…'
            : result && ('message' in result ? result.message : result.suggestion)}
      </output>
      {result && 'suggestion' in result && (
        <HStack>
          <Button
            label="Use suggested name"
            onClick={() => {
              restore.current = 'name';
              apply(result.suggestion);
              setOpen(false);
            }}
          />
        </HStack>
      )}
    </>
  );
}
