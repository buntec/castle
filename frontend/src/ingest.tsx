// *Add files*: the files picked or dropped, and their upload, which goes on
// while the dialog is closed. See `src/web_ingest.rs` for the server's side.
import {createContext, useCallback, useContext, useEffect, useMemo, useRef, useState} from 'react';
import type {ReactNode} from 'react';
import {useAnnounce} from '@astryxdesign/core/hooks';
import {ApiError, MAX_TAG, SignedOut, ingestCheck, ingestTag, upload} from './api';
import {
  fileInfo,
  groupUploads,
  isBadPath,
  isExcluded,
  isExcludedName,
  relativePath,
  uploadBody,
  withoutRepeats,
} from './ingestFiles';
import type {Entry} from './ingestFiles';
import {useOcr} from './ocr';
import {TagTally} from './tags';
import type {TagReply} from './tags';

/** Most files one run adds. */
export const MAX_FILES = 100_000;
/** Uploads at once. */
const PARALLEL = 3;
/** Paths asked about at once before uploading (the server takes 10,000). */
const CHECK_CHUNK = 2000;
/** How long to wait before trying again while another castle command has the store. */
const BUSY_WAIT_MS = 3000;
/** The longest wait: each "busy" doubles it up to this, so a long castle
 *  command does not get the same files sent in full every few seconds. */
const MAX_BUSY_WAIT_MS = 60_000;
/** Times a file whose copy was deleted meanwhile is sent again. */
const MAX_ATTEMPTS = 3;

export type IngestOptions = {
  /** Logged as the files' device. */
  device: string;
  /** Put before every path: `` or `/Users/sam`. */
  prefix: string;
  /** Add content removed from the store before (`--allow-removed`). */
  allowRemoved: boolean;
  /** Queue OCR of new scans. */
  ocr: boolean;
  /** Given to every file the run adds or finds unchanged, as `castle ingest
   *  --tag`; each once (`distinctTags`). */
  tags: string[];
};

export type Failure = {entry: Entry; error: string};

export type RunPhase = 'checking' | 'uploading' | 'done' | 'cancelled' | 'stopped';

export type Run = {
  phase: RunPhase;
  options: IngestOptions;
  /** Files given, and how many of them were skipped by name or as unchanged. */
  files: number;
  excluded: number;
  unchanged: number;
  /** Files and bytes to send, and bytes sent so far. */
  toSend: number;
  bytes: number;
  sentBytes: number;
  /** Files sent and done with, whatever became of them. */
  finished: number;
  stored: number;
  storedBytes: number;
  known: number;
  removed: number;
  failures: Failure[];
  /** Waiting for another castle command to let go of the store. */
  isWaiting: boolean;
  /** Why the run stopped before sending everything. */
  stopError: string | null;
  ocrQueued: number;
  ocrErrors: string[];
  /** The options' tags as written: in the store's spelling if it had them. */
  tags: string[];
  /** Files' content that gained a tag, and that had them all already. */
  tagged: number;
  alreadyTagged: number;
};

export function isRunning(run: Run | null): boolean {
  return run != null && (run.phase === 'checking' || run.phase === 'uploading');
}

type Ingest = {
  /** Files picked or dropped, not yet sent. */
  selection: Entry[];
  /** Problems reading what was dropped or picked. */
  selectionErrors: string[];
  /** Reading dropped folders. */
  isReading: boolean;
  addFiles: (files: File[], relative: (f: File) => string) => void;
  clearSelection: () => void;
  /** The current or last run; null before one, or once dismissed. */
  run: Run | null;
  start: (options: IngestOptions) => void;
  /** Send the files that failed again. */
  retryFailed: () => void;
  cancel: () => void;
  /** Forget a finished run. */
  dismiss: () => void;
  isDialogOpen: boolean;
  setDialogOpen: (open: boolean) => void;
  /** Files are dragged over the page. */
  isDragging: boolean;
  /** Notify views after a scan or an Add files run. */
  refresh: () => void;
  /** Call `listener` when a run has added files. */
  onFinished: (listener: () => void) => () => void;
};

const Context = createContext<Ingest | null>(null);

export function useIngest(): Ingest | null {
  return useContext(Context);
}

function sleep(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise(resolve => {
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(() => {
      signal.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    signal.addEventListener('abort', onAbort, {once: true});
  });
}

function messageOf(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/** A dropped item's files, read folder by folder; folders `castle ingest`
 *  skips are not read. */
async function readEntry(entry: FileSystemEntry, out: Entry[], errors: string[]): Promise<void> {
  if (isExcludedName(entry.name)) return;
  if (entry.isFile) {
    try {
      const file = await new Promise<File>((resolve, reject) =>
        (entry as FileSystemFileEntry).file(resolve, reject),
      );
      out.push({file, path: relativePath(file.name, entry.fullPath)});
    } catch (e) {
      errors.push(`${entry.fullPath}: ${messageOf(e)}`);
    }
    return;
  }
  if (!entry.isDirectory) return;
  const reader = (entry as FileSystemDirectoryEntry).createReader();
  // A folder's entries come a batch at a time, until an empty one.
  for (;;) {
    let batch: FileSystemEntry[];
    try {
      batch = await new Promise<FileSystemEntry[]>((resolve, reject) =>
        reader.readEntries(resolve, reject),
      );
    } catch (e) {
      errors.push(`${entry.fullPath}: ${messageOf(e)}`);
      return;
    }
    if (batch.length === 0) return;
    for (const child of batch) {
      if (out.length > MAX_FILES) return;
      await readEntry(child, out, errors);
    }
  }
}

/** The files of a drop: entries must be taken while the event lasts. */
function droppedEntries(dt: DataTransfer): {entries: FileSystemEntry[]; files: File[]} {
  const entries: FileSystemEntry[] = [];
  const files: File[] = [];
  for (const item of Array.from(dt.items)) {
    if (item.kind !== 'file') continue;
    const entry = item.webkitGetAsEntry?.() ?? null;
    if (entry != null) entries.push(entry);
    else {
      const file = item.getAsFile();
      if (file != null) files.push(file);
    }
  }
  return {entries, files};
}

function hasFiles(e: DragEvent): boolean {
  return e.dataTransfer?.types.includes('Files') ?? false;
}

/**
 * Holds what is picked for *Add files* and sends it. Dropping files anywhere
 * on the page opens the dialog with them.
 */
export function IngestProvider({children, onSignedOut}: {children: ReactNode; onSignedOut: () => void}) {
  const [selection, setSelection] = useState<Entry[]>([]);
  const [selectionErrors, setSelectionErrors] = useState<string[]>([]);
  const [isReading, setIsReading] = useState(false);
  const [run, setRun] = useState<Run | null>(null);
  const [isDialogOpen, setDialogOpen] = useState(false);
  const [isDragging, setIsDragging] = useState(false);
  const abort = useRef<AbortController | null>(null);
  const listeners = useRef(new Set<() => void>());
  const running = useRef(false);
  const ocr = useOcr();
  const announce = useAnnounce();

  // What `add` adds to, current between renders.
  const selected = useRef<Entry[]>([]);
  const select = useCallback((entries: Entry[]) => {
    selected.current = entries;
    setSelection(entries);
  }, []);

  const add = useCallback(
    (entries: Entry[], errors: string[]) => {
      const all = withoutRepeats([...selected.current, ...entries]);
      if (all.length > MAX_FILES) {
        errors = [
          ...errors,
          `Not added: at most ${MAX_FILES.toLocaleString()} files can be added at once. Add fewer at a time.`,
        ];
      } else select(all);
      if (errors.length > 0) setSelectionErrors(e => [...e, ...errors]);
    },
    [select],
  );

  const addFiles = useCallback(
    (files: File[], relative: (f: File) => string) =>
      add(
        files.map(file => ({file, path: relativePath(file.name, relative(file))})),
        [],
      ),
    [add],
  );

  // Drops anywhere on the page. A drop that is not taken would make the
  // browser open the file in place of the page, so every drop of files is.
  useEffect(() => {
    let depth = 0;
    /** Drops whose folders are being read. */
    let reading = 0;
    const onEnter = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      depth += 1;
      setIsDragging(true);
    };
    const onOver = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      e.preventDefault();
      if (e.dataTransfer != null) e.dataTransfer.dropEffect = running.current ? 'none' : 'copy';
    };
    const onLeave = (e: DragEvent) => {
      if (!hasFiles(e)) return;
      depth = Math.max(0, depth - 1);
      if (depth === 0) setIsDragging(false);
    };
    const onDrop = (e: DragEvent) => {
      if (!hasFiles(e) || e.dataTransfer == null) return;
      e.preventDefault();
      depth = 0;
      setIsDragging(false);
      if (running.current) {
        announce('Wait until the files being added are done, then add more.', 'assertive');
        return;
      }
      const {entries, files} = droppedEntries(e.dataTransfer);
      // A finished run's summary gives way to the files dropped.
      setRun(null);
      setDialogOpen(true);
      reading += 1;
      setIsReading(true);
      void (async () => {
        const out: Entry[] = files.map(file => ({file, path: relativePath(file.name, '')}));
        const errors: string[] = [];
        for (const entry of entries) await readEntry(entry, out, errors);
        add(out, errors);
        // Done once every drop is read.
        reading -= 1;
        if (reading === 0) setIsReading(false);
      })();
    };
    window.addEventListener('dragenter', onEnter);
    window.addEventListener('dragover', onOver);
    window.addEventListener('dragleave', onLeave);
    window.addEventListener('drop', onDrop);
    return () => {
      window.removeEventListener('dragenter', onEnter);
      window.removeEventListener('dragover', onOver);
      window.removeEventListener('dragleave', onLeave);
      window.removeEventListener('drop', onDrop);
    };
  }, [add, announce]);

  // Leaving the page stops the upload: the browser has the only list of what is left.
  useEffect(() => {
    if (!isRunning(run)) return;
    const onBeforeUnload = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', onBeforeUnload);
    return () => window.removeEventListener('beforeunload', onBeforeUnload);
  }, [run]);

  // Stop uploading when signed out or gone.
  useEffect(() => () => abort.current?.abort(), []);

  const refresh = useCallback(() => listeners.current.forEach(l => l()), []);

  const execute = useCallback(
    async (given: Entry[], options: IngestOptions) => {
      const controller = new AbortController();
      abort.current = controller;
      const signal = controller.signal;
      running.current = true;
      const state: Run = {
        phase: 'checking',
        options,
        files: given.length,
        excluded: 0,
        unchanged: 0,
        toSend: 0,
        bytes: 0,
        sentBytes: 0,
        finished: 0,
        stored: 0,
        storedBytes: 0,
        known: 0,
        removed: 0,
        failures: [],
        isWaiting: false,
        stopError: null,
        ocrQueued: 0,
        ocrErrors: [],
        tags: options.tags,
        tagged: 0,
        alreadyTagged: 0,
      };
      const show = () => setRun({...state, failures: [...state.failures]});
      show();
      let signedOut = false;
      // How long the next wait for a busy store is; back to the shortest
      // once the store answers. Uploads told "busy" during the same wait
      // share it, rather than each doubling the next.
      let busyWait = BUSY_WAIT_MS;
      let waitUntil = 0;
      const waitForStore = async (until: AbortSignal) => {
        const now = Date.now();
        if (now >= waitUntil) {
          waitUntil = now + busyWait;
          busyWait = Math.min(busyWait * 2, MAX_BUSY_WAIT_MS);
        }
        await sleep(waitUntil - now, until);
      };
      const tally = new TagTally(options.tags);
      const countTags = (reply: TagReply) => {
        tally.add(reply);
        state.tags = tally.tags;
        state.tagged = tally.tagged;
        state.alreadyTagged = tally.alreadyTagged;
      };
      const fail = (entries: Entry[], error: string) =>
        state.failures.push(...entries.map(entry => ({entry, error})));

      const included: Entry[] = [];
      for (const e of given) {
        // As the server checks it: with the folder put before it.
        if (isExcluded(options.prefix + e.path)) state.excluded += 1;
        else if (isBadPath(options.prefix + e.path)) fail([e], 'Its path cannot be logged');
        else included.push(e);
      }

      // Which files need not be sent.
      const toSend: Entry[] = [];
      let checked = 0;
      while (checked < included.length && !signal.aborted && state.stopError == null) {
        const chunk = included.slice(checked, checked + CHECK_CHUNK);
        try {
          const {unchanged, hashes} = await ingestCheck(
            options.device,
            chunk.map(e => fileInfo(e, options.prefix)),
            signal,
          );
          // Not sent, so tagged on their own, as castle ingest tags files it
          // skips. Done again if this fails: tagging twice changes nothing.
          const toTag = hashes.filter(h => h != null);
          if (options.tags.length > 0) {
            for (let i = 0; i < toTag.length; i += MAX_TAG) {
              countTags(
                await ingestTag(options.device, options.tags, toTag.slice(i, i + MAX_TAG), signal),
              );
            }
          }
          chunk.forEach((e, j) => {
            if (unchanged[j]) state.unchanged += 1;
            else toSend.push(e);
          });
          state.isWaiting = false;
          busyWait = BUSY_WAIT_MS;
          checked += chunk.length;
        } catch (e) {
          if (signal.aborted) break;
          if (e instanceof SignedOut) {
            signedOut = true;
            state.stopError = 'Signed out';
          } else if (e instanceof ApiError && e.status === 503) {
            state.isWaiting = true;
            show();
            await waitForStore(signal);
          } else state.stopError = messageOf(e);
        }
        show();
      }
      // Stopped while checking: what was not checked is not sent either.
      const unchecked = included.slice(checked);
      state.toSend = toSend.length;
      state.bytes = toSend.reduce((n, e) => n + e.file.size, 0);
      state.phase = 'uploading';
      show();

      // Stops the uploads: cancelling does, and so does an error every
      // upload would get, which then need not run to their end.
      const uploads = new AbortController();
      // Cancelled while checking: the abort event has fired already.
      if (signal.aborted) uploads.abort();
      else signal.addEventListener('abort', () => uploads.abort(), {once: true});
      const stop = (error: string) => {
        state.stopError = error;
        uploads.abort();
      };

      type Group = {entries: Entry[]; attempt: number};
      const queue: Group[] = groupUploads(toSend).map(entries => ({entries, attempt: 1}));
      const inFlight = new Map<number, number>();
      let doneBytes = 0;
      let nextId = 0;
      const progress = () => {
        let sent = doneBytes;
        inFlight.forEach(n => (sent += n));
        state.sentBytes = Math.min(sent, state.bytes);
      };

      const worker = async () => {
        while (!uploads.signal.aborted && state.stopError == null) {
          const group = queue.shift();
          if (group == null) return;
          const id = nextId++;
          const body = uploadBody(group.entries, options.prefix, options);
          const groupBytes = group.entries.reduce((n, e) => n + e.file.size, 0);
          // The manifest line is sent first: progress counts the files only.
          const overhead = body.size - groupBytes;
          inFlight.set(id, 0);
          try {
            const reply = await upload(
              body,
              sent => {
                inFlight.set(id, Math.max(0, sent - overhead));
                progress();
                show();
              },
              uploads.signal,
            );
            inFlight.delete(id);
            state.isWaiting = false;
            busyWait = BUSY_WAIT_MS;
            const again: Entry[] = [];
            reply.files.forEach((f, i) => {
              const entry = group.entries[i];
              switch (f.status) {
                case 'stored':
                  state.stored += 1;
                  state.storedBytes += entry.file.size;
                  break;
                case 'known':
                  state.known += 1;
                  break;
                case 'removed':
                  state.removed += 1;
                  break;
                case 'excluded':
                  state.excluded += 1;
                  break;
                case 'interrupted':
                  if (group.attempt < MAX_ATTEMPTS) again.push(entry);
                  else fail([entry], 'Interrupted by other castle commands, again and again');
                  break;
                case 'failed':
                  fail([entry], f.error ?? 'Failed');
                  break;
              }
              if (f.status !== 'interrupted' || group.attempt >= MAX_ATTEMPTS) {
                state.finished += 1;
                doneBytes += entry.file.size;
              }
            });
            if (again.length > 0) queue.push({entries: again, attempt: group.attempt + 1});
            countTags(reply.tags);
            state.ocrQueued += reply.ocr_queued;
            if (reply.ocr_error != null && !state.ocrErrors.includes(reply.ocr_error)) {
              state.ocrErrors.push(reply.ocr_error);
            }
          } catch (e) {
            inFlight.delete(id);
            if (uploads.signal.aborted) {
              // Stopped by another upload's error: listed as not sent.
              if (!signal.aborted) queue.unshift(group);
              return;
            }
            if (e instanceof SignedOut) {
              signedOut = true;
              queue.unshift(group);
              stop('Signed out');
            } else if (e instanceof ApiError && e.status === 503) {
              // Sent again once the store is free.
              state.isWaiting = true;
              queue.unshift(group);
              progress();
              show();
              await waitForStore(uploads.signal);
            } else if (e instanceof ApiError && (e.status === 0 || e.status === 400)) {
              // These files only: a file that cannot be read, or a broken connection.
              fail(group.entries, e.message);
              state.finished += group.entries.length;
              doneBytes += groupBytes;
            } else {
              // The store's own trouble (a full disk, say): every file would
              // fail. This request's files were sent, and some may have been
              // stored before it failed: sending them again is safe, as those
              // come back already in the store.
              fail(
                group.entries,
                `Not confirmed: ${messageOf(e)}. Some may be stored; Retry failed is safe.`,
              );
              state.finished += group.entries.length;
              doneBytes += groupBytes;
              stop(messageOf(e));
            }
          }
          progress();
          show();
        }
      };
      await Promise.all(Array.from({length: PARALLEL}, worker));

      if (!signal.aborted && state.stopError != null) {
        for (const g of queue) fail(g.entries, `Not sent: ${state.stopError}`);
        fail(unchecked, `Not sent: ${state.stopError}`);
      }
      state.isWaiting = false;
      state.phase = signal.aborted ? 'cancelled' : state.stopError != null ? 'stopped' : 'done';
      show();
      running.current = false;
      if (abort.current === controller) abort.current = null;
      if (signedOut) onSignedOut();
      if (state.stored + state.known + state.tagged > 0) refresh();
      if (state.ocrQueued > 0) ocr?.refresh();
      announce(
        state.phase === 'cancelled'
          ? 'Adding files cancelled'
          : `Adding files ${state.phase === 'done' ? 'done' : 'stopped'}: ${state.stored} new, ${state.failures.length} failed`,
        state.failures.length > 0 ? 'assertive' : 'polite',
      );
    },
    [ocr, onSignedOut, announce, refresh],
  );

  const start = useCallback(
    (options: IngestOptions) => {
      if (running.current || selection.length === 0) return;
      const given = selection;
      select([]);
      setSelectionErrors([]);
      void execute(given, options);
    },
    [selection, select, execute],
  );

  const retryFailed = useCallback(() => {
    if (running.current || run == null || run.failures.length === 0) return;
    void execute(
      run.failures.map(f => f.entry),
      run.options,
    );
  }, [run, execute]);

  const onFinished = useCallback((listener: () => void) => {
    listeners.current.add(listener);
    return () => {
      listeners.current.delete(listener);
    };
  }, []);

  const value = useMemo<Ingest>(
    () => ({
      selection,
      selectionErrors,
      isReading,
      addFiles,
      clearSelection: () => {
        select([]);
        setSelectionErrors([]);
      },
      run,
      start,
      retryFailed,
      cancel: () => abort.current?.abort(),
      dismiss: () => {
        if (!running.current) setRun(null);
      },
      isDialogOpen,
      setDialogOpen,
      isDragging,
      refresh,
      onFinished,
    }),
    [
      selection,
      selectionErrors,
      isReading,
      addFiles,
      select,
      run,
      start,
      retryFailed,
      isDialogOpen,
      isDragging,
      refresh,
      onFinished,
    ],
  );

  return <Context.Provider value={value}>{children}</Context.Provider>;
}
