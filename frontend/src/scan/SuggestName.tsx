import {useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {LanguagePicker, useLangs} from '../components/Ocr';
import {useOcr} from '../ocr';
import {suggestedName} from './naming';

export function SuggestName({
  image,
  name,
  apply,
}: {
  image?: Blob;
  name: string | null;
  apply: (value: string) => void;
}) {
  const languages = useOcr()?.languages ?? null;
  const [langs, setLangs] = useLangs(languages);
  const lang = langs.join('+');
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<string | null>();
  const request = useRef<AbortController | null>(null);

  useLayoutEffect(() => {
    setResult(undefined);
    setBusy(false);
    return () => request.current?.abort();
  }, [image, name, lang, open]);

  async function read() {
    if (!image || busy) return;
    const controller = new AbortController();
    request.current = controller;
    const {signal} = controller;
    setBusy(true);
    setResult(undefined);
    let suggestion = null;
    try {
      const response = await fetch('/api/ocr/scan-header?' + new URLSearchParams({lang}), {
        method: 'POST',
        body: image,
        signal,
        cache: 'no-store',
      });
      if (response.ok) suggestion = suggestedName(await response.json());
    } catch {
      // A missing tool, expired session or network error must leave Save usable.
    }
    if (!signal.aborted) {
      setResult(suggestion);
      setBusy(false);
    }
  }

  if (!open)
    return (
      <HStack>
        <Button label="Suggest name" onClick={() => setOpen(true)} />
      </HStack>
    );
  return (
    <>
      {languages?.languages.length ? (
        <LanguagePicker languages={languages} value={langs} onChange={setLangs} />
      ) : (
        <Text>OCR languages unavailable</Text>
      )}
      <HStack gap={2} wrap="wrap">
        <Button
          label="Read first page on Castle"
          isDisabled={!image || busy || !lang || langs.length > 8}
          onClick={() => void read()}
        />
        <Button label="Cancel" onClick={() => setOpen(false)} />
      </HStack>
      <output aria-live="polite" style={{overflowWrap: 'anywhere'}}>
        {langs.length > 8
          ? 'Pick up to eight languages'
          : busy
            ? 'Reading first page…'
            : result === null
              ? 'No reliable name available'
              : result}
      </output>
      {result && (
        <HStack>
          <Button
            label="Use suggested name"
            onClick={() => {
              apply(result);
              setOpen(false);
            }}
          />
        </HStack>
      )}
    </>
  );
}
