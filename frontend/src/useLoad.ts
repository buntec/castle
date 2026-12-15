import {useEffect, useState} from 'react';
import {ApiError, SignedOut} from './api';

export type Load<T> = {
  data: T | null;
  error: ApiError | null;
  isLoading: boolean;
  reload: () => void;
};

/**
 * Keep results visible during reloads. Changing the key hides old results
 * and aborts their request. A null key pauses fetching.
 */
export function useLoad<T>(
  fetcher: (signal: AbortSignal) => Promise<T>,
  onSignedOut: () => void,
  key: string | null = '',
): Load<T> {
  const [result, setResult] = useState<{
    key: string;
    data: T | null;
    error: ApiError | null;
  } | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    if (key == null) return;
    const abort = new AbortController();
    setIsLoading(true);
    fetcher(abort.signal)
      .then(d => {
        if (!abort.signal.aborted) setResult({key, data: d, error: null});
      })
      .catch((e: unknown) => {
        if (abort.signal.aborted) return;
        if (e instanceof SignedOut) onSignedOut();
        else setResult({key, data: null, error: e instanceof ApiError ? e : new ApiError(0, String(e))});
      })
      .finally(() => {
        if (!abort.signal.aborted) setIsLoading(false);
      });
    return () => abort.abort();
    // `fetcher` is a fresh closure each render; `key` and `attempt` drive reloads.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, attempt, onSignedOut]);

  const current = result?.key === key ? result : null;
  return {
    data: current?.data ?? null,
    error: current?.error ?? null,
    isLoading: key != null && (current == null || isLoading),
    reload: () => setAttempt(a => a + 1),
  };
}
