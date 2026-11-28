import {useEffect, useState} from 'react';
import {ApiError, SignedOut} from './api';

export type Load<T> = {
  data: T | null;
  error: ApiError | null;
  isLoading: boolean;
  reload: () => void;
};

/** Fetch once (and again on `reload`), aborting when the page goes away. */
export function useLoad<T>(
  fetcher: (signal: AbortSignal) => Promise<T>,
  onSignedOut: () => void,
): Load<T> {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<ApiError | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    const abort = new AbortController();
    setIsLoading(true);
    fetcher(abort.signal)
      .then(d => {
        setData(d);
        setError(null);
      })
      .catch((e: unknown) => {
        if (abort.signal.aborted) return;
        if (e instanceof SignedOut) onSignedOut();
        else setError(e instanceof ApiError ? e : new ApiError(0, String(e)));
      })
      .finally(() => {
        if (!abort.signal.aborted) setIsLoading(false);
      });
    return () => abort.abort();
    // `fetcher` is a fresh closure each render; `attempt` drives reloads.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [attempt, onSignedOut]);

  return {data, error, isLoading, reload: () => setAttempt(a => a + 1)};
}
