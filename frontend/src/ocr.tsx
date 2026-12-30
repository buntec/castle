import {createContext, useCallback, useContext, useEffect, useMemo, useRef, useState} from 'react';
import type {ReactNode} from 'react';
import {cancelOcr, cancelWaitingOcr, ocr, ocrJobs, ocrLanguages, SignedOut} from './api';
import type {OcrJob, OcrLanguages, OcrReply, OcrStatus} from './api';

/** How often the jobs are asked about while some wait or run. */
const POLL_MS = 1000;

export function isActive(status: OcrStatus): boolean {
  return status === 'queued' || status === 'running';
}

/** A job's status in words. */
export function statusText(job: OcrJob): string {
  switch (job.status) {
    case 'queued':
      return 'Waiting';
    case 'running':
      return 'Running';
    case 'done':
      return 'Done: text found';
    case 'no_text':
      return 'Done: found no text';
    case 'failed':
      return job.error != null ? `Failed: ${job.error}` : 'Failed';
    case 'cancelled':
      return 'Cancelled';
  }
}

type Ocr = {
  /** The languages OCR can use; null until known. */
  languages: OcrLanguages | null;
  /** Every job the server remembers, oldest first. */
  jobs: OcrJob[];
  /** The latest job for a file, if any. */
  jobFor: (hash: string) => OcrJob | null;
  start: (hashes: string[], lang: string | null, images: boolean) => Promise<OcrReply>;
  cancel: (id: number) => Promise<void>;
  /** Cancel every job waiting. */
  cancelWaiting: () => Promise<void>;
  /** Ask about the jobs again now: some were queued elsewhere (by *Add
   *  files*), or files were removed (theirs are gone). */
  refresh: () => void;
  /** Call `listener` with the files whose OCR finished and kept text (or found none). */
  onFinished: (listener: (hashes: string[]) => void) => () => void;
};

const Context = createContext<Ocr | null>(null);

/** OCR jobs and what OCR can do, for the pages below; null outside a provider. */
export function useOcr(): Ocr | null {
  return useContext(Context);
}

/**
 * Keeps track of the server's OCR jobs: asks about them while any wait or
 * run, and tells listeners which files got their text.
 */
export function OcrProvider({children, onSignedOut}: {children: ReactNode; onSignedOut: () => void}) {
  const [languages, setLanguages] = useState<OcrLanguages | null>(null);
  const [jobs, setJobs] = useState<OcrJob[]>([]);
  const [poll, setPoll] = useState(0);
  const listeners = useRef(new Set<(hashes: string[]) => void>());
  /** Jobs seen waiting or running, by id: those that finish since are news. */
  const active = useRef(new Set<number>());

  const update = useCallback((next: OcrJob[]) => {
    const finished: string[] = [];
    for (const j of next) {
      if (isActive(j.status)) active.current.add(j.id);
      else if (active.current.delete(j.id) && (j.status === 'done' || j.status === 'no_text')) {
        finished.push(j.hash);
      }
    }
    setJobs(next);
    if (finished.length > 0) listeners.current.forEach(l => l(finished));
  }, []);

  useEffect(() => {
    const abort = new AbortController();
    ocrLanguages(abort.signal)
      .then(setLanguages)
      .catch((e: unknown) => {
        if (abort.signal.aborted) return;
        if (e instanceof SignedOut) onSignedOut();
        else setLanguages({
          available: false,
          error: 'Could not check OCR tools. Reload the page to try again.',
          languages: [],
          default: '',
        });
      });
    return () => abort.abort();
  }, [onSignedOut]);

  // Once, then again while jobs wait or run.
  useEffect(() => {
    const abort = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const ask = () => {
      ocrJobs(abort.signal)
        .then(next => {
          update(next);
          if (next.some(j => isActive(j.status))) timer = setTimeout(ask, POLL_MS);
        })
        .catch((e: unknown) => {
          if (abort.signal.aborted) return;
          if (e instanceof SignedOut) onSignedOut();
          // The store may be busy, the server restarting, or an open scan
          // waiting for a sign-in elsewhere: ask again later.
          timer = setTimeout(ask, POLL_MS * 5);
        });
    };
    ask();
    return () => {
      abort.abort();
      clearTimeout(timer);
    };
  }, [poll, update, onSignedOut]);

  const value = useMemo<Ocr>(
    () => ({
      languages,
      jobs,
      jobFor: hash => {
        for (let i = jobs.length - 1; i >= 0; i--) {
          if (jobs[i].hash === hash) return jobs[i];
        }
        return null;
      },
      start: async (hashes, lang, images) => {
        const reply = await ocr(hashes, lang, images);
        // Seen as started now: one that is done before the next poll is news too.
        for (const j of reply.jobs) active.current.add(j.id);
        setPoll(p => p + 1);
        return reply;
      },
      cancel: async id => {
        await cancelOcr(id);
        setPoll(p => p + 1);
      },
      cancelWaiting: async () => {
        await cancelWaitingOcr();
        setPoll(p => p + 1);
      },
      refresh: () => setPoll(p => p + 1),
      onFinished: listener => {
        listeners.current.add(listener);
        return () => listeners.current.delete(listener);
      },
    }),
    [languages, jobs],
  );

  return <Context.Provider value={value}>{children}</Context.Provider>;
}
