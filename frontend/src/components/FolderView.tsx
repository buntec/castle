import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import type {Dispatch, SetStateAction} from 'react';
import {Badge} from '@astryxdesign/core/Badge';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Icon} from '@astryxdesign/core/Icon';
import {IconButton} from '@astryxdesign/core/IconButton';
import {HStack, StackItem} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {Spinner} from '@astryxdesign/core/Spinner';
import {
  Table,
  pixel,
  proportional,
  useTableTreeData,
  useTableTreeState,
} from '@astryxdesign/core/Table';
import type {TableColumn} from '@astryxdesign/core/Table';
import {Text} from '@astryxdesign/core/Text';
import {CircleAlert, Download, Folder as FolderIcon, HardDrive, ListFilter} from 'lucide-react';
import {ApiError, SignedOut, folderDevices, folderListing, isGlobError} from '../api';
import type {Filters, FolderDevice, FolderListing} from '../api';
import {bytes, count, takenAt, unixDate} from '../format';
import {
  appendPage,
  buildRows,
  isExpandable,
  listingKey,
  listingRowId,
  loadingStatus,
  markStale,
  moreLabel,
  onlyFolder,
  parseKey,
  pickTarget,
  toLoad,
  versionsLabel,
  zipTarget,
} from '../folderTree';
import type {FolderStatus, Loaded, Row, ZipTarget} from '../folderTree';
import {isVersionPicked, pathHex, pickState, setPicked, setVersionPicked} from '../folderSelection';
import type {FolderPicks} from '../folderSelection';
import {DATE_INFO, headerTips} from './headerTips';
import {KindIcon} from './KindIcon';
import {ZipDownload} from './ZipDownload';

/** Typing pauses this long before the tree loads again, as for a search. */
const DEBOUNCE_MS = 250;

type Props = {
  filters: Filters;
  /** Bumped when files changed: what is loaded loads again, as it was opened. */
  revision: number;
  onSelect: (hash: string) => void;
  /** Search only this folder: its path as text, ending in `/`. */
  onFilterFolder: (path: string) => void;
  /** What the search found, as far as known (`FolderStatus`). */
  onStatus: (status: FolderStatus) => void;
  /** The rows ticked for a change to many files at once. */
  picks: FolderPicks;
  onPicksChange: Dispatch<SetStateAction<FolderPicks>>;
  onSignedOut: () => void;
};

const FOLDER_TIPS = headerTips<Row>({date: ['About Date', DATE_INFO]});

function asApiError(e: unknown): ApiError {
  return e instanceof ApiError ? e : new ApiError(0, String(e));
}

/**
 * The files the search finds, by the folders they were ingested from, device
 * by device. A folder's contents load when it is opened.
 */
export function FolderView({
  filters,
  revision,
  onSelect,
  onFilterFolder,
  onStatus,
  picks,
  onPicksChange,
  onSignedOut,
}: Props) {
  // The tree shown: its devices, and the search they and every folder
  // listed under them are for. Until another search's devices arrive, it
  // stays, and so do the filters its folders load with.
  const [shown, setShown] = useState<{devices: FolderDevice[]; filters: Filters} | null>(null);
  const [error, setError] = useState<ApiError | null>(null);
  const [listings, setListings] = useState<ReadonlyMap<string, Loaded>>(() => new Map());
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(() => new Set());
  const [attempt, setAttempt] = useState(0);
  // The folder the "Download as zip" dialog is open for.
  const [zip, setZip] = useState<ZipTarget | null>(null);
  // The requests of the tree shown: aborted when it loads again.
  const abort = useRef(new AbortController());
  // The filters of the latest devices loaded: whether a reply is a new search.
  const loadedFilters = useRef<Filters | null>(null);
  // Folders opened because they were all there was in theirs: once each.
  const autoOpened = useRef(new Set<string>());
  // The status reported last: a reload with the same filters keeps its numbers.
  const reported = useRef<FolderStatus | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    const report = (status: FolderStatus) => {
      reported.current = status;
      onStatus(status);
    };
    report(loadingStatus(reported.current, filters));
    const timer = window.setTimeout(() => {
      folderDevices(filters, controller.signal)
        .then(({devices: found, near_place}) => {
          abort.current.abort();
          abort.current = controller;
          const isNewSearch = loadedFilters.current !== filters;
          loadedFilters.current = filters;
          setShown({devices: found, filters});
          setError(null);
          // A new search loads everything again and starts with its devices
          // open. Files changed: what is loaded stays shown, with the pages
          // of files opened, until it has loaded again.
          setListings(m => (isNewSearch ? new Map() : markStale(m)));
          if (isNewSearch) {
            autoOpened.current = new Set();
            setExpanded(new Set(found.map(d => listingRowId(listingKey(d.name, '')))));
          }
          report({
            files: found.reduce((n, d) => n + d.files, 0),
            isLoading: false,
            nearPlace: near_place,
            error: null,
            filters,
          });
        })
        .catch((e: unknown) => {
          if (controller.signal.aborted) return;
          if (e instanceof SignedOut) onSignedOut();
          else {
            const error = asApiError(e);
            setError(error);
            report({files: null, isLoading: false, nearPlace: null, error, filters});
          }
        });
    }, DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      // Only the devices' request: the tree shown keeps loading until replaced.
      if (abort.current !== controller) controller.abort();
    };
  }, [filters, revision, attempt, onStatus, onSignedOut]);
  // Stop everything when the view goes away.
  useEffect(() => () => abort.current.abort(), []);

  const retryListing = useCallback((key: string) => {
    setListings(m => {
      const next = new Map(m);
      next.delete(key);
      return next;
    });
  }, []);

  const shownFilters = shown?.filters ?? filters;
  const closeZip = useCallback(() => setZip(null), []);
  const loadMore = useCallback(
    (key: string) => {
      const loaded = listings.get(key);
      if (loaded?.status !== 'done' || loaded.isLoadingMore) return;
      const signal = abort.current.signal;
      const update = (f: (l: Extract<Loaded, {status: 'done'}>) => Loaded) =>
        setListings(m => {
          const now = m.get(key);
          return now?.status === 'done' ? new Map(m).set(key, f(now)) : m;
        });
      update(l => ({...l, isLoadingMore: true, moreError: null}));
      const {device, dir} = parseKey(key);
      // The filters of the folder shown, not of a search still loading.
      folderListing(shownFilters, device, dir, loaded.listing.files.length, signal)
        .then((page: FolderListing) => {
          if (signal.aborted) return;
          update(l => ({
            ...l,
            listing: appendPage(l.listing, page),
            isLoadingMore: false,
          }));
        })
        .catch((e: unknown) => {
          if (signal.aborted) return;
          if (e instanceof SignedOut) onSignedOut();
          else update(l => ({...l, isLoadingMore: false, moreError: asApiError(e)}));
        });
    },
    [listings, shownFilters, onSignedOut],
  );

  const devices = shown?.devices ?? null;
  const data = useMemo(() => buildRows(devices ?? [], listings), [devices, listings]);
  const {visibleData, treeConfig} = useTableTreeState<Row>({
    data,
    idKey: 'id',
    expandedIds: expanded,
    onExpandedIdsChange: setExpanded,
    isItemExpandable: isExpandable,
    indent: 'md',
  });

  // Load the folders that are open, shown (not under a closed one) and not
  // loaded (or loaded before files changed), with the filters of the tree shown.
  useEffect(() => {
    if (shown == null) return;
    const keys = toLoad(visibleData, expanded, listings);
    if (keys.length === 0) return;
    const signal = abort.current.signal;
    // As many files as were shown: the pages opened stay open.
    const want = new Map(
      keys.map(k => {
        const l = listings.get(k);
        return [k, l?.status === 'done' ? l.listing.files.length : 0];
      }),
    );
    setListings(m => {
      const next = new Map(m);
      for (const k of keys) {
        const l = m.get(k);
        // A stale listing stays shown while it loads again.
        next.set(k, l?.status === 'done' ? {...l, isStale: false} : {status: 'loading'});
      }
      return next;
    });
    for (const key of keys) {
      const {device, dir} = parseKey(key);
      loadListing(shown.filters, device, dir, want.get(key) ?? 0, signal)
        .then(listing => {
          if (signal.aborted) return;
          setListings(m =>
            new Map(m).set(key, {
              status: 'done',
              listing,
              isLoadingMore: false,
              moreError: null,
              isStale: false,
            }),
          );
          // A folder that holds only one folder: open that one too.
          const only = onlyFolder(listing);
          if (only != null) {
            const id = listingRowId(listingKey(device, only.dir));
            if (!autoOpened.current.has(id)) {
              autoOpened.current.add(id);
              setExpanded(e => new Set(e).add(id));
            }
          }
        })
        .catch((e: unknown) => {
          if (signal.aborted) return;
          if (e instanceof SignedOut) onSignedOut();
          else setListings(m => new Map(m).set(key, {status: 'error', error: asApiError(e)}));
        });
    }
  }, [shown, visibleData, expanded, listings, onSignedOut]);
  const tree = useTableTreeData<Row>({
    ...treeConfig,
    // Not the checkboxes' column.
    treeColumnKey: 'name',
    getRowLabel: row => {
      switch (row.type) {
        case 'device':
          return row.device.name;
        case 'folder':
          return row.folder.name;
        case 'file':
          return row.file.versions.length > 1
            ? `${row.file.name}, ${versionsLabel(row.file.versions.length)}`
            : row.file.name;
        default:
          return '';
      }
    },
  });

  // The tree shown is an earlier search's until this one's arrives: ticks
  // would go to rows the new search may not have.
  const isPickable = shown?.filters === filters;
  const columns = useMemo<TableColumn<Row>[]>(
    () => [
      {
        key: 'pick',
        header: '',
        width: pixel(48),
        renderCell: row => {
          if (row.type === 'version') {
            // The current version is the file's row.
            if (row.isCurrent) return null;
            const v = {
              device: row.device,
              path: pathHex(row.file),
              hash: row.version.hash,
              label: `${row.device}:${row.file.path}`,
            };
            return (
              <CheckboxInput
                label={`Select the earlier version of ${row.file.name}`}
                isLabelHidden
                size="sm"
                value={isVersionPicked(picks, v)}
                onChange={on => onPicksChange(p => setVersionPicked(p, v, on))}
                isDisabled={!isPickable}
              />
            );
          }
          const target = pickTarget(row);
          if (target == null) return null;
          const state = pickState(picks, target.node);
          return (
            <CheckboxInput
              label={`Select ${target.label}`}
              isLabelHidden
              size="sm"
              value={state}
              // Indeterminate: all of it.
              onChange={() =>
                onPicksChange(p => setPicked(p, target.node, target.label, state !== true))
              }
              isDisabled={!isPickable}
            />
          );
        },
      },
      {
        key: 'name',
        header: 'Name',
        width: proportional(3, {minWidth: 280}),
        renderCell: row => {
          switch (row.type) {
            case 'device':
              return (
                <HStack gap={2} vAlign="center">
                  <Icon icon={HardDrive} size="sm" color="secondary" />
                  <StackItem size="fill">
                    <Text weight="medium" wordBreak="break-word">
                      {row.device.name}
                    </Text>
                  </StackItem>
                  <Text type="supporting" color="secondary" textWrap="nowrap">
                    {filesLabel(row.device.files)}
                  </Text>
                  <ZipButton name={row.device.name} onClick={() => setZip(zipTarget(row))} />
                </HStack>
              );
            case 'folder':
              return (
                <HStack gap={2} vAlign="center">
                  <Icon icon={FolderIcon} size="sm" color="secondary" />
                  <StackItem size="fill">
                    <Text wordBreak="break-word">{row.folder.name}</Text>
                  </StackItem>
                  <Text type="supporting" color="secondary" textWrap="nowrap">
                    {filesLabel(row.folder.files)}
                  </Text>
                  <IconButton
                    label={`Show only ${row.folder.path}`}
                    tooltip="Show only this folder"
                    icon={<Icon icon={ListFilter} size="sm" />}
                    variant="ghost"
                    size="sm"
                    onClick={() => onFilterFolder(row.folder.path)}
                  />
                  <ZipButton name={row.folder.path} onClick={() => setZip(zipTarget(row))} />
                </HStack>
              );
            case 'file': {
              const current = row.file.versions[0];
              return (
                <HStack gap={2} vAlign="center">
                  <KindIcon kind={current.kind} size="sm" />
                  <Link onClick={() => onSelect(current.hash)} weight="medium">
                    {row.file.name}
                  </Link>
                  {row.file.versions.length > 1 && (
                    <Badge label={versionsLabel(row.file.versions.length)} />
                  )}
                </HStack>
              );
            }
            case 'version':
              return (
                <HStack gap={2} vAlign="center">
                  <KindIcon kind={row.version.kind} size="sm" />
                  <Link onClick={() => onSelect(row.version.hash)}>
                    {row.isCurrent ? 'Current version' : 'Earlier version'}
                  </Link>
                </HStack>
              );
            case 'more':
              return (
                <HStack gap={2} vAlign="center">
                  <Button
                    label={moreLabel(row.count)}
                    size="sm"
                    isLoading={row.isLoading}
                    onClick={() => loadMore(row.key)}
                  />
                  {row.error != null && (
                    <>
                      <Icon icon={CircleAlert} size="sm" color="error" />
                      <Text color="secondary">{row.error.message}</Text>
                    </>
                  )}
                </HStack>
              );
            case 'loading':
              return (
                <HStack gap={2} vAlign="center">
                  <Spinner size="sm" />
                  <Text color="secondary">Loading…</Text>
                </HStack>
              );
            case 'error':
              return (
                <HStack gap={2} vAlign="center" wrap="wrap">
                  <Icon icon={CircleAlert} size="sm" color="error" />
                  <Text color="secondary">
                    {row.error.status === 503 ? 'The store is busy' : row.error.message}
                  </Text>
                  <Button label="Retry" size="sm" onClick={() => retryListing(row.key)} />
                </HStack>
              );
          }
        },
      },
      {
        key: 'date',
        header: 'Date',
        width: pixel(180),
        renderCell: row => {
          const v = versionOf(row);
          return v == null ? null : <Text hasTabularNumbers>{takenAt(v.taken_at)}</Text>;
        },
      },
      {
        key: 'added',
        header: 'Added',
        width: pixel(180),
        renderCell: row => {
          const v = versionOf(row);
          return v == null ? null : <Text hasTabularNumbers>{unixDate(v.first_at)}</Text>;
        },
      },
      {
        key: 'modified',
        header: 'Modified',
        width: pixel(180),
        renderCell: row => {
          const v = versionOf(row);
          return v == null ? null : (
            <Text hasTabularNumbers>{v.mtime == null ? '–' : unixDate(v.mtime)}</Text>
          );
        },
      },
      {
        key: 'type',
        header: 'MIME type',
        width: proportional(1, {minWidth: 140}),
        renderCell: row => {
          const v = versionOf(row);
          return v == null ? null : (
            <Text color="secondary" maxLines={1}>
              {v.mime ?? 'Unknown'}
            </Text>
          );
        },
      },
      {
        key: 'size',
        header: 'Size',
        width: pixel(100),
        align: 'end',
        renderCell: row => {
          const n =
            row.type === 'device'
              ? row.device.bytes
              : row.type === 'folder'
                ? row.folder.bytes
                : versionOf(row)?.size;
          return n == null ? null : <Text hasTabularNumbers>{bytes(n)}</Text>;
        },
      },
    ],
    [onSelect, onFilterFolder, loadMore, retryListing, picks, onPicksChange, isPickable],
  );

  // The dialog belongs to the tree: when the tree goes (an error, no
  // matches), so does it, and it never reopens by itself when the tree is back.
  const isTreeShown = error == null && devices != null && devices.length > 0;
  useEffect(() => {
    if (!isTreeShown) setZip(null);
  }, [isTreeShown]);

  // An invalid path glob shows under its field, on the search page.
  if (isGlobError(error)) return null;
  if (error != null) {
    return (
      <Banner
        status={error.status === 503 ? 'warning' : 'error'}
        title={error.status === 503 ? 'The store is busy' : 'Search failed'}
        description={error.message}
        endContent={
          error.status === 400 ? undefined : (
            <Button label="Retry" size="sm" onClick={() => setAttempt(a => a + 1)} />
          )
        }
      />
    );
  }
  if (devices == null || devices.length === 0) return null;
  return (
    <>
      <Table<Row>
        data={visibleData}
        columns={columns}
        idKey="id"
        plugins={{tree, tips: FOLDER_TIPS}}
        density="compact"
        dividers="rows"
        hasHover
      />
      <ZipDownload
        target={zip}
        filters={shownFilters}
        onClose={closeZip}
        onSignedOut={onSignedOut}
      />
    </>
  );
}

function ZipButton({name, onClick}: {name: string; onClick: () => void}) {
  return (
    <IconButton
      label={`Download ${name} as zip`}
      tooltip="Download as zip"
      icon={<Icon icon={Download} size="sm" />}
      variant="ghost"
      size="sm"
      onClick={onClick}
    />
  );
}

/** A folder's listing with at least `want` files, where it has that many:
 *  the first page, then the next ones. */
async function loadListing(
  filters: Filters,
  device: string,
  dir: string,
  want: number,
  signal: AbortSignal,
): Promise<FolderListing> {
  let listing = await folderListing(filters, device, dir, 0, signal);
  while (listing.more_files > 0 && listing.files.length < want) {
    const page = await folderListing(filters, device, dir, listing.files.length, signal);
    if (page.files.length === 0) break;
    listing = appendPage(listing, page);
  }
  return listing;
}

function filesLabel(n: number): string {
  return `${count(n)} ${n === 1 ? 'file' : 'files'}`;
}

/** The content a file or version row shows: a file's current one. */
function versionOf(row: Row) {
  return row.type === 'file' ? row.file.versions[0] : row.type === 'version' ? row.version : null;
}
