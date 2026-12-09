import {useCallback, useEffect, useId, useMemo, useRef, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {EmptyState} from '@astryxdesign/core/EmptyState';
import {Field} from '@astryxdesign/core/Field';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, LayoutContent, LayoutHeader, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {Section} from '@astryxdesign/core/Section';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Selector} from '@astryxdesign/core/Selector';
import {Switch} from '@astryxdesign/core/Switch';
import {
  Table,
  pixel,
  proportional,
  useTableSelection,
  useTableSortable,
} from '@astryxdesign/core/Table';
import type {TableColumn, TableSortState} from '@astryxdesign/core/Table';
import {Heading, Text} from '@astryxdesign/core/Text';
import {TextInput} from '@astryxdesign/core/TextInput';
import {Token} from '@astryxdesign/core/Token';
import {Tokenizer} from '@astryxdesign/core/Tokenizer';
import {
  ArrowDownWideNarrow,
  ArrowUpNarrowWide,
  FolderTree,
  LayoutGrid,
  List as ListIcon,
  Map as MapIcon,
  Search as SearchIcon,
} from 'lucide-react';
import {
  ApiError,
  DEFAULT_SORT,
  find,
  folderSelection,
  hasAnyFilter,
  isGlobError,
  KINDS,
  NO_FILTERS,
  SignedOut,
  SORT_KEYS,
} from '../api';
import type {Filters, FindReply, Hit, Kind, Sort, SortKey} from '../api';
import {BulkActions, MAX_FILES} from '../components/BulkActions';
import type {ResolvedSelection} from '../components/BulkActions';
import {DetailFrame} from '../components/DetailFrame';
import {FolderView} from '../components/FolderView';
import {InfoCheckbox} from '../components/InfoCheckbox';
import {DATE_INFO, headerTips} from '../components/headerTips';
import type {FolderStatus} from '../folderTree';
import {
  isEmpty,
  NO_PICKS,
  selectionContext,
  selectionRequest,
  withoutUnused,
} from '../folderSelection';
import type {FolderPicks} from '../folderSelection';
import {OcrJobList} from '../components/Ocr';
import {AddFilesBanner} from '../components/AddFiles';
import {MapView} from '../components/MapView';
import type {Area} from '../components/MapView';
import {PhotoGrid} from '../components/PhotoGrid';
import {Timeline} from '../components/Timeline';
import {Preview} from '../components/Preview';
import {bytes, count, splitPath, takenAt, unixDate} from '../format';
import {boxParam, nearParam, parseBox, parseCircle, radiusParam} from '../map/geo';
import {useIngest} from '../ingest';
import {useOcr} from '../ocr';
import {tagItem, tagSource} from '../tagSource';

const PATH_INFO = 'Part of a path a file was ingested from, e.g. taxes/2021. Not case-sensitive.';
const GLOB_INFO =
  'A pattern the whole path a file was ingested from must match, not case-sensitive. ' +
  '* is any text, also across /; ? any one character; ** any folders; ' +
  '[abc] or [a-z] one of these, [!abc] none of them; {jpg,png} either. ' +
  'E.g. *.jpg, */2019/*.pdf, *invoice*.';

const PAGE = 100;
const NO_FOLDER_STATUS: FolderStatus = {
  files: null,
  isLoading: false,
  nearPlace: null,
  error: null,
  filters: null,
};
/** The most points the map shows: the server's limit. */
const MAP_LIMIT = 10_000;
/** Typing pauses this long before a search runs. */
const DEBOUNCE_MS = 250;
/** The store was busy: the Folders selection is counted again after this. */
const BUSY_RECOUNT_MS = 2_000;

type Props = {
  filters: Filters;
  onFiltersChange: (filters: Filters) => void;
  selected: string | null;
  onSelect: (hash: string | null) => void;
  view: ResultView;
  onViewChange: (view: ResultView) => void;
  /** Whether the list shows a preview of each file. */
  hasThumbnails: boolean;
  onThumbnailsChange: (on: boolean) => void;
  /** Whether the timeline of capture dates shows above the results. */
  hasTimeline: boolean;
  onTimelineChange: (on: boolean) => void;
  sort: Sort;
  onSortChange: (sort: Sort) => void;
  onSignedOut: () => void;
};

export type ResultView = 'list' | 'grid' | 'map' | 'folders';

/**
 * Whether Shift was held for the latest click or key press. A checkbox's
 * change event does not say, so a range selection asks this instead.
 */
function useShiftHeld(): React.RefObject<boolean> {
  const held = useRef(false);
  useEffect(() => {
    const note = (e: PointerEvent | KeyboardEvent) => {
      held.current = e.shiftKey;
    };
    const release = () => {
      held.current = false;
    };
    const events = ['pointerdown', 'keydown', 'keyup'] as const;
    events.forEach(e => window.addEventListener(e, note, true));
    window.addEventListener('blur', release);
    return () => {
      events.forEach(e => window.removeEventListener(e, note, true));
      window.removeEventListener('blur', release);
    };
  }, []);
  return held;
}

const LIST_TIPS = headerTips<Hit>({taken: ['About Date', DATE_INFO]});

export function SearchPage({
  filters,
  onFiltersChange,
  selected,
  onSelect,
  view,
  onViewChange,
  hasThumbnails,
  onThumbnailsChange,
  hasTimeline,
  onTimelineChange,
  sort,
  onSortChange,
  onSignedOut,
}: Props) {
  const [limit, setLimit] = useState(PAGE);
  // The path field's group, which its label names.
  const pathFieldID = useId();
  // The rows on screen and the sort the server applied to them. Until a
  // request for a new sort succeeds, the headers keep describing these rows.
  // The map asks only for files with a location: its replies are not the list's.
  const isMap = view === 'map';
  // The Folders view asks for folders, not a page of files.
  const isFolders = view === 'folders';
  // With the filters they were found with: until another search replies, the
  // empty state speaks of the search shown.
  const [shown, setShown] = useState<{
    reply: FindReply;
    sort: Sort;
    isMap: boolean;
    filters: Filters;
  } | null>(null);
  const reply = shown != null && shown.isMap === isMap && !isFolders ? shown.reply : null;
  const [reportedFolderStatus, setFolderStatus] = useState<FolderStatus>(NO_FOLDER_STATUS);
  // A status for other filters is an earlier search's: the Folders view has
  // not yet seen these (its effect runs after this render). Searching, then.
  const folderStatus: FolderStatus =
    reportedFolderStatus.filters === filters
      ? reportedFolderStatus
      : {files: null, isLoading: true, nearPlace: null, error: null, filters};
  // Left behind by the Folders view, it would show for a moment on return.
  useEffect(() => {
    if (!isFolders) setFolderStatus(NO_FOLDER_STATUS);
  }, [isFolders]);
  // Files at one spot of the map, listed by clicking them.
  const [spot, setSpot] = useState<Hit[] | null>(null);
  // The latest search's failure, with the filters it was for: another
  // search's error (an invalid path glob under its field) goes as soon as
  // the filters change, as the Folders view's does.
  const [failed, setFailed] = useState<{error: ApiError; filters: Filters} | null>(null);
  const error = failed != null && failed.filters === filters ? failed.error : null;
  const [isLoading, setIsLoading] = useState(false);
  const [retry, setRetry] = useState(0);
  // Files picked for a change to many at once, and the last one picked or
  // unpicked, where a Shift-click range starts.
  const [picked, setPicked] = useState<ReadonlySet<string>>(() => new Set());
  const [anchor, setAnchor] = useState<string | null>(null);
  const isShiftHeld = useShiftHeld();
  // Bumped when files changed, so that open details are loaded again.
  const [revision, setRevision] = useState(0);

  // Rows ticked in the Folders view, and how many files they hold, as
  // counted for those rows (`picks`) after files last changed (`retry`).
  const [folderPicks, setFolderPicks] = useState<FolderPicks>(NO_PICKS);
  const [folderCount, setFolderCount] = useState<{
    picks: FolderPicks;
    retry: number;
    files: number | null;
    paths: number | null;
    error: string | null;
  } | null>(null);

  // Another search: the picked files may not be in it.
  useEffect(() => {
    setPicked(new Set());
    setAnchor(null);
    setFolderPicks(NO_PICKS);
  }, [filters]);
  // The Folders view's selection is its own: it goes with the view.
  useEffect(() => {
    if (!isFolders) setFolderPicks(NO_PICKS);
  }, [isFolders]);
  // Count what the rows ticked hold, once ticking pauses; again when files
  // changed (retry): tags or a removal may change what matches.
  useEffect(() => {
    if (!isFolders || isEmpty(folderPicks)) return;
    const abort = new AbortController();
    const recount = () => {
      folderSelection(filters, selectionRequest(folderPicks), true, abort.signal)
        .then(r => {
          // Ticks of rows no longer shown (an edit took them out of the
          // search) select nothing: dropped, the count stays theirs.
          const kept = withoutUnused(folderPicks, r.unused);
          if (kept !== folderPicks) setFolderPicks(p => (p === folderPicks ? kept : p));
          setFolderCount({picks: kept, retry, files: r.files, paths: r.paths, error: null});
        })
        .catch((e: unknown) => {
          if (abort.signal.aborted) return;
          if (e instanceof SignedOut) {
            onSignedOut();
            return;
          }
          const isBusy = e instanceof ApiError && e.status === 503;
          setFolderCount({
            picks: folderPicks,
            retry,
            files: null,
            paths: null,
            error: isBusy
              ? 'The store is busy: the selected files could not be counted'
              : `Could not count the selected files: ${e instanceof Error ? e.message : String(e)}`,
          });
          // Busy goes away by itself: counted again, the actions held until then.
          if (isBusy) timer = window.setTimeout(recount, BUSY_RECOUNT_MS);
        });
    };
    let timer = window.setTimeout(recount, DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      abort.abort();
    };
  }, [isFolders, folderPicks, filters, retry, onSignedOut]);
  // Its files, when an action is picked: the ones the dialog then changes.
  const resolveFolders = useCallback(
    async (signal: AbortSignal) => {
      const r = await folderSelection(filters, selectionRequest(folderPicks), false, signal);
      if (r.hits == null) {
        throw new Error(
          `${count(r.files)} files selected: at most ${count(MAX_FILES)} at once. Select fewer folders.`,
        );
      }
      return {hits: r.hits, context: selectionContext(r, folderPicks)};
    },
    [filters, folderPicks],
  );
  const folderSelected = useMemo<ResolvedSelection>(() => {
    const isNone = isEmpty(folderPicks);
    // Counted for other rows, or before files changed: counting again, the
    // actions held until then.
    const counted = isNone
      ? {files: 0, paths: 0, error: null}
      : folderCount?.picks === folderPicks && folderCount.retry === retry
        ? folderCount
        : {files: null, paths: null, error: null};
    return {
      files: counted.files,
      paths: counted.paths,
      error: counted.error,
      hasTicks: !isNone || folderPicks.marks.size > 0,
      resolve: resolveFolders,
    };
  }, [folderPicks, folderCount, retry, resolveFolders]);
  const clearFolderPicks = useCallback(() => setFolderPicks(NO_PICKS), []);

  const set = <K extends keyof Filters>(key: K, value: Filters[K]) => {
    setLimit(PAGE);
    onFiltersChange({...filters, [key]: value});
  };
  // Stable while the filters are, so the Folders view's columns are not
  // made anew on every render.
  const filterFolder = useCallback(
    (path: string) => {
      setLimit(PAGE);
      onFiltersChange({...filters, path, pathGlob: false});
    },
    [filters, onFiltersChange],
  );

  // A tag in the results adds itself to the filter.
  const filterByTag = useCallback(
    (tag: string) => {
      if (filters.tags.includes(tag)) return;
      setLimit(PAGE);
      onFiltersChange({...filters, tags: [...filters.tags, tag]});
    },
    [filters, onFiltersChange],
  );

  const changeSort = useCallback(
    (next: Sort) => {
      setLimit(PAGE);
      onSortChange(next);
    },
    [onSortChange],
  );

  // The column headers show and change the same sort as the controls above.
  const appliedSort = shown?.sort ?? sort;
  const tableSort = useMemo<TableSortState<SortKey>>(
    () => [
      {
        sortKey: appliedSort.key,
        direction: appliedSort.isDescending ? 'descending' : 'ascending',
      },
    ],
    [appliedSort],
  );
  const sortPlugin = useTableSortable<Hit, SortKey>({
    sort: tableSort,
    onSortChange: useCallback(
      (next: TableSortState<SortKey>) => {
        const [first] = next;
        // The column menu's "Clear sort" sends no sort: back to the default.
        changeSort(
          first == null
            ? DEFAULT_SORT
            : {key: first.sortKey, isDescending: first.direction === 'descending'},
        );
      },
      [changeSort],
    ),
    allowUnsortedState: false,
  });

  useEffect(() => {
    if (isFolders) {
      // The Folders view loads, and reports failures, by itself.
      setIsLoading(false);
      setFailed(null);
      return;
    }
    const abort = new AbortController();
    setIsLoading(true);
    const timer = window.setTimeout(() => {
      find(filters, sort, isMap ? MAP_LIMIT : limit, abort.signal, isMap)
        .then(r => {
          setShown({reply: r, sort, isMap, filters});
          setFailed(null);
          // Only files on screen stay picked: a change goes to what is seen.
          const onScreen = new Set(r.hits.map(h => h.hash));
          setPicked(p => (p.size === 0 ? p : new Set([...p].filter(h => onScreen.has(h)))));
        })
        .catch((e: unknown) => {
          if (abort.signal.aborted) return;
          if (e instanceof SignedOut) onSignedOut();
          else
            setFailed({error: e instanceof ApiError ? e : new ApiError(0, String(e)), filters});
        })
        .finally(() => {
          if (!abort.signal.aborted) setIsLoading(false);
        });
    }, DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      abort.abort();
    };
  }, [filters, sort, limit, isMap, isFolders, retry, onSignedOut]);
  // A new search closes the files picked at one spot; a change made in a
  // file's details (retry) does not.
  useEffect(() => setSpot(null), [filters, sort, isMap]);

  // Files whose OCR finished have text now: search again. Their details
  // load again by themselves (DetailFrame).
  const ocr = useOcr();
  useEffect(() => ocr?.onFinished(() => setRetry(r => r + 1)), [ocr]);
  // Files added: they may match.
  const ingest = useIngest();
  const onIngested = ingest?.onFinished;
  useEffect(() => onIngested?.(() => setRetry(r => r + 1)), [onIngested]);

  // The place Near named, unless that search failed: then the one shown
  // is an earlier search's.
  const nearPlace = isFolders
    ? folderStatus.nearPlace
    : error == null
      ? (reply?.near_place ?? null)
      : null;

  // Both apply when both are filled in by hand.
  const areas = useMemo<Area[]>(() => {
    const box = parseBox(filters.within);
    const circle = parseCircle(filters.near, filters.radius, nearPlace);
    return [...(box != null ? [{box}] : []), ...(circle != null ? [{circle}] : [])];
  }, [filters.within, filters.near, filters.radius, nearPlace]);

  // An area drawn on the map replaces the one searched before.
  const searchArea = useCallback(
    (a: Area) => {
      setLimit(PAGE);
      onFiltersChange(
        'box' in a
          ? {...filters, within: boxParam(a.box), near: '', radius: ''}
          : {
              ...filters,
              within: '',
              near: nearParam(a.circle),
              radius: radiusParam(a.circle),
            },
      );
    },
    [filters, onFiltersChange],
  );

  const hasFilters = hasAnyFilter(filters);
  // Whether the search shown had filters: after "Clear all", until its search
  // replies, no match is still no match, not an empty store. (The Folders
  // view's status is not shown while a new search loads; files changed, it
  // stays for the same filters.)
  const hadFilters =
    shown != null && reply != null ? hasAnyFilter(shown.filters) : hasFilters;
  // Once the search for these filters failed, no other reply is coming: an
  // earlier search's "No files match" would stay, beside the error.
  const isEmptyStale = error != null && shown != null && shown.filters !== filters;
  const hits = useMemo(() => reply?.hits ?? [], [reply]);
  // An invalid path glob: shown under its field, not as a failed search.
  const searchError = isFolders ? folderStatus.error : error;
  const globError = isGlobError(searchError) ? searchError : null;

  // A Shift-click range runs through the files of the list clicked in: all
  // results, or the files at one spot of the map, never files not shown.
  const pickIn = useCallback(
    (list: Hit[]) => (hit: Hit, isPicked: boolean) => {
      const from = anchor == null ? -1 : list.findIndex(h => h.hash === anchor);
      const to = list.findIndex(h => h.hash === hit.hash);
      const range =
        isShiftHeld.current && from >= 0 && to >= 0
          ? list.slice(Math.min(from, to), Math.max(from, to) + 1)
          : [hit];
      setPicked(p => {
        const next = new Set(p);
        for (const h of range) {
          if (isPicked) next.add(h.hash);
          else next.delete(h.hash);
        }
        return next;
      });
      setAnchor(hit.hash);
    },
    [anchor, isShiftHeld],
  );
  const pick = useMemo(() => pickIn(hits), [pickIn, hits]);
  const pickAtSpot = useMemo(() => pickIn(spot ?? []), [pickIn, spot]);
  const pickAll = (isPicked: boolean) => {
    setPicked(isPicked ? new Set(hits.map(h => h.hash)) : new Set());
    setAnchor(null);
  };
  const clearPicked = useCallback(() => {
    setPicked(new Set());
    setAnchor(null);
  }, []);
  // Files removed from the store: out of the details, the selection and the
  // files at one spot, and the results searched again.
  const removed = (hashes: string[]) => {
    // Whatever deleted them (the selection bar, a file's details), the
    // Folders selection goes: a tick on a path may now select an earlier
    // version that became current. Also with none known (`[]`): a delete
    // that failed part way may have removed some.
    setFolderPicks(NO_PICKS);
    const gone = new Set(hashes);
    if (selected != null && gone.has(selected)) onSelect(null);
    setPicked(p => new Set([...p].filter(h => !gone.has(h))));
    setSpot(s => {
      const left = s?.filter(h => !gone.has(h.hash)) ?? [];
      return left.length > 0 ? left : null;
    });
    setRetry(r => r + 1);
  };

  const pickedHits = useMemo(() => hits.filter(h => picked.has(h.hash)), [hits, picked]);
  const isAllPicked = hits.length > 0 && pickedHits.length === hits.length;
  const selectionPlugin = useTableSelection<Hit>({
    getIsItemSelected: hit => picked.has(hit.hash),
    onSelectItem: ({item, isSelected}) => pick(item, isSelected),
    onSelectAll: ({isAllSelected}) => pickAll(isAllSelected),
    getIsAllSelected: () => isAllPicked,
    getIsIndeterminate: () => pickedHits.length > 0 && !isAllPicked,
    getRowLabel: hit => splitPath(hit.paths[0] ?? hit.hash)[0],
  });

  const columns = useMemo<TableColumn<Hit>[]>(
    () => [
      // Without thumbnails, no Preview renders: none is requested.
      ...(hasThumbnails
        ? [
            {
              key: 'preview',
              header: '',
              // A 64px preview; the cell adds its padding.
              width: pixel(92),
              renderCell: (hit: Hit) => (
                <Preview hash={hit.hash} kind={hit.kind} mime={hit.mime} alt="" />
              ),
            },
          ]
        : []),
      {
        key: 'name',
        header: 'Name',
        sortable: true,
        width: proportional(3, {minWidth: 240}),
        renderCell: hit => {
          const [name, dir] = splitPath(hit.paths[0] ?? hit.hash);
          const more = hit.paths.length > 1 ? ` · +${hit.paths.length - 1} more` : '';
          return (
            <VStack gap={0.5}>
              <Link onClick={() => onSelect(hit.hash)} weight="medium">
                {name}
              </Link>
              <Text type="supporting" color="secondary" maxLines={1}>
                {dir + more}
              </Text>
              {hit.tags.length > 0 && (
                <HStack gap={1} wrap="wrap" paddingBlockStart={1}>
                  {hit.tags.map(t => (
                    <Token
                      key={t}
                      label={t}
                      size="sm"
                      description="Show only files with this tag"
                      onClick={() => filterByTag(t)}
                    />
                  ))}
                </HStack>
              )}
            </VStack>
          );
        },
      },
      {
        key: 'taken',
        header: 'Date',
        sortable: true,
        width: pixel(180),
        renderCell: hit => <Text hasTabularNumbers>{takenAt(hit.taken_at)}</Text>,
      },
      {
        key: 'added',
        header: 'Added',
        sortable: true,
        width: pixel(180),
        renderCell: hit => <Text hasTabularNumbers>{unixDate(hit.first_seen)}</Text>,
      },
      {
        key: 'type',
        header: 'MIME type',
        sortable: true,
        width: proportional(1, {minWidth: 140}),
        renderCell: hit => (
          <Text color="secondary" maxLines={1}>
            {hit.mime ?? 'Unknown'}
          </Text>
        ),
      },
      {
        key: 'size',
        header: 'Size',
        sortable: true,
        width: pixel(100),
        align: 'end',
        renderCell: hit => <Text hasTabularNumbers>{bytes(hit.size)}</Text>,
      },
    ],
    [onSelect, filterByTag, hasThumbnails],
  );

  const header = (
    <LayoutHeader hasDivider label="Search">
      <VStack gap={0}>
        {/* Always there, hidden when idle: showing it moves nothing below it. */}
        <StackItem
          style={{visibility: (isFolders ? folderStatus.isLoading : isLoading) ? 'visible' : 'hidden'}}
        >
          <ProgressBar label="Searching" isLabelHidden isIndeterminate />
        </StackItem>
        <Section variant="transparent" padding={4}>
          <VStack gap={3}>
            <HStack gap={3} vAlign="center" wrap="wrap">
              <StackItem size="fill">
                <TextInput
                  label="Text"
                  isLabelHidden
                  type="search"
                  placeholder='Search the text of your files: lease AND 2019, "exact phrase"'
                  startIcon={SearchIcon}
                  value={filters.text}
                  onChange={v => set('text', v)}
                  isDisabled={filters.noText}
                  hasClear
                  hasAutoFocus
                />
              </StackItem>
              <InfoCheckbox
                label="Without text"
                info="Files with no searchable text, such as scans"
                value={filters.noText}
                onChange={v => set('noText', v)}
                isDisabled={filters.text.trim() !== ''}
                disabledMessage="Clear the text search to list files without text"
              />
              <Selector
                label="Kind"
                isLabelHidden
                placeholder="Any kind"
                options={KINDS.map(k => ({value: k, label: k}))}
                value={filters.kind}
                onChange={v => set('kind', v as Kind | null)}
                hasClear
                width={160}
              />
            </HStack>
            {/* From the top: an error under the path field makes it taller
                without moving the fields beside it. */}
            <HStack gap={3} wrap="wrap" vAlign="start">
              {/* The path and its Glob switch: one label above both, and
                  any error below both, so they stay together on wrap. */}
              <Field
                label={filters.pathGlob ? 'Path matches' : 'Path contains'}
                inputID={pathFieldID}
                isGroupLabel
                labelTooltip={filters.pathGlob ? GLOB_INFO : PATH_INFO}
                status={globError != null ? {type: 'error', message: globError.message} : undefined}
                width={280}
              >
                <HStack gap={2} vAlign="center">
                  <TextInput
                    label={filters.pathGlob ? 'Path matches' : 'Path contains'}
                    isLabelHidden
                    size="sm"
                    value={filters.path}
                    onChange={v => set('path', v)}
                    status={globError != null ? {type: 'error'} : undefined}
                    hasClear
                    width={200}
                  />
                  <Switch
                    label="Glob"
                    size="sm"
                    labelTooltip="Match the path against a pattern such as *.jpg, instead of looking for a part of it"
                    value={filters.pathGlob}
                    onChange={v => set('pathGlob', v)}
                  />
                </HStack>
              </Field>
              <TextInput
                label="Type starts with"
                size="sm"
                labelTooltip="Start of the MIME type, e.g. image/ or application/pdf"
                value={filters.mime}
                onChange={v => set('mime', v)}
                hasClear
                width={160}
              />
              <Tokenizer
                label="Tags"
                size="sm"
                labelTooltip="Files that have all of these tags. Not case-sensitive."
                placeholder="Any"
                searchSource={tagSource}
                value={filters.tags.map(t => tagItem(t))}
                onChange={items =>
                  set(
                    'tags',
                    items.map(i => i.label),
                  )
                }
                hasEntriesOnFocus
                emptySearchText="No such tag"
                width={220}
              />
              <TextInput
                label="Date from"
                size="sm"
                labelTooltip="On or after this date: 2019, 2019-06 or 2019-06-01. When a photo or video was taken, or a document's date."
                value={filters.after}
                onChange={v => set('after', v)}
                hasClear
                width={130}
              />
              <TextInput
                label="Date before"
                size="sm"
                labelTooltip="Before this date: 2019, 2019-07 or 2019-07-01. When a photo or video was taken, or a document's date."
                value={filters.before}
                onChange={v => set('before', v)}
                hasClear
                width={130}
              />
              <TextInput
                label="Near"
                size="sm"
                labelTooltip="Where a photo was taken: a city or town (Paris, or Paris, Texas) or latitude,longitude in degrees, e.g. 38.72,-9.14"
                value={filters.near}
                onChange={v => set('near', v)}
                hasClear
                width={180}
              />
              <TextInput
                label="Radius (km)"
                size="sm"
                inputMode="decimal"
                labelTooltip="Distance from Near, in km. 5 when empty."
                value={filters.radius}
                onChange={v => set('radius', v)}
                isDisabled={filters.near.trim() === ''}
                width={100}
              />
              <TextInput
                label="Within"
                size="sm"
                labelTooltip="Located within this box: south,west,north,east in degrees, e.g. 36,-10,44,4. Draw one on the map."
                value={filters.within}
                onChange={v => set('within', v)}
                hasClear
                width={180}
              />
              {hasFilters && (
                // Level with the fields' boxes, below their labels.
                <StackItem crossAlignSelf="end">
                  <Button
                    label="Clear all"
                    variant="ghost"
                    size="sm"
                    onClick={() => onFiltersChange(NO_FILTERS)}
                  />
                </StackItem>
              )}
            </HStack>
          </VStack>
        </Section>
      </VStack>
    </LayoutHeader>
  );

  const content = (
    <LayoutContent role="main" padding={4} label="Results">
      <VStack gap={4}>
        <BulkActions
          selected={pickedHits}
          resolved={isFolders ? folderSelected : null}
          hasResults={isFolders ? (folderStatus.files ?? 0) > 0 : hits.length > 0}
          onClearSelection={isFolders ? clearFolderPicks : clearPicked}
          onChanged={changed => {
            setRetry(r => r + 1);
            // Open details load again only if their file changed.
            if (selected != null && changed.includes(selected)) setRevision(r => r + 1);
          }}
          onRemoved={removed}
          onSignedOut={onSignedOut}
        />
        <AddFilesBanner />
        <OcrJobList onSelect={onSelect} onSignedOut={onSignedOut} />
        {error != null && globError == null && (
          <Banner
            status={error.status === 503 ? 'warning' : 'error'}
            title={error.status === 503 ? 'The store is busy' : 'Search failed'}
            description={error.message}
            endContent={
              error.status === 400 ? undefined : (
                <Button label="Retry" size="sm" onClick={() => setRetry(r => r + 1)} />
              )
            }
          />
        )}
        {/* The view switch shows always: no search, empty or failed, leaves
            the map without a way back to the list. */}
        <VStack gap={2}>
          {/* Wraps in a narrow pane instead of squeezing the controls. */}
          <HStack gap={3} vAlign="center" wrap="wrap">
            <StackItem size="fill">
              {isFolders && folderStatus.files != null && folderStatus.files > 0 && (
                <Heading level={1}>
                  {`${count(folderStatus.files)} ${folderStatus.files === 1 ? 'file' : 'files'}`}
                </Heading>
              )}
              {reply != null && hits.length > 0 && (
                <Heading level={1}>
                  {reply.truncated
                    ? `First ${count(hits.length)} matches${isMap ? ' with a location' : ''}`
                    : `${count(hits.length)} ${hits.length === 1 ? 'file' : 'files'}${isMap ? ' with a location' : ''}`}
                </Heading>
              )}
            </StackItem>
            {!isMap && !isFolders && (
              <HStack gap={1} vAlign="center">
                <Selector
                  label="Sort by"
                  isLabelHidden
                  size="sm"
                  options={SORT_KEYS}
                  value={sort.key}
                  onChange={v => {
                    if (v != null) changeSort({...sort, key: v as SortKey});
                  }}
                  width={140}
                />
                <Button
                  label={`Reverse sort order, now ${sort.isDescending ? 'descending' : 'ascending'}`}
                  tooltip={sort.isDescending ? 'Descending: reverse it' : 'Ascending: reverse it'}
                  isIconOnly
                  icon={
                    <Icon
                      icon={sort.isDescending ? ArrowDownWideNarrow : ArrowUpNarrowWide}
                      size="sm"
                    />
                  }
                  variant="ghost"
                  size="sm"
                  onClick={() => changeSort({...sort, isDescending: !sort.isDescending})}
                />
              </HStack>
            )}
            <Switch label="Timeline" size="sm" value={hasTimeline} onChange={onTimelineChange} />
            {view === 'list' && (
              <Switch
                label="Thumbnails"
                size="sm"
                value={hasThumbnails}
                onChange={onThumbnailsChange}
              />
            )}
            {view === 'grid' && (
              <CheckboxInput
                label="Select all"
                size="sm"
                value={isAllPicked ? true : pickedHits.length > 0 ? 'indeterminate' : false}
                onChange={pickAll}
                isDisabled={hits.length === 0}
              />
            )}
            <SegmentedControl
              label="Show results as"
              size="sm"
              value={view}
              onChange={v => onViewChange(v as ResultView)}>
              <SegmentedControlItem
                value="list"
                label="List"
                icon={<Icon icon={ListIcon} size="sm" />}
              />
              <SegmentedControlItem
                value="grid"
                label="Grid"
                icon={<Icon icon={LayoutGrid} size="sm" />}
              />
              <SegmentedControlItem
                value="map"
                label="Map"
                icon={<Icon icon={MapIcon} size="sm" />}
              />
              <SegmentedControlItem
                value="folders"
                label="Folders"
                icon={<Icon icon={FolderTree} size="sm" />}
              />
            </SegmentedControl>
          </HStack>
          {/* All files the search finds, over time; a period picked narrows it.
              Hidden, it is not mounted: nothing is asked of the server. */}
          {hasTimeline && (
            <Timeline
              filters={filters}
              located={isMap}
              onRangeChange={(after, before) => {
                setLimit(PAGE);
                onFiltersChange({...filters, after, before});
              }}
              onSignedOut={onSignedOut}
              revision={retry}
            />
          )}
          {/* A name can mean several places: say which one was searched,
              unless the search shown is not the one in the filters. */}
          {nearPlace != null && (
            <Text type="supporting" color="secondary">
              Near {nearPlace}
            </Text>
          )}
          {((reply != null && hits.length === 0 && !isEmptyStale) ||
            (isFolders && folderStatus.files === 0)) && (
            <EmptyState
              icon={<Icon icon={isMap ? MapIcon : SearchIcon} size="lg" />}
              title={
                isMap
                  ? 'No files with a location match'
                  : hadFilters
                    ? 'No files match'
                    : 'The store is empty'
              }
              description={
                isMap && !hadFilters
                  ? 'Photos and videos get a location from their GPS metadata, or from a correction in their details.'
                  : hadFilters
                    ? nearPlace != null
                      ? `Searched near ${nearPlace}. Try a larger radius, fewer words or clear a filter.`
                      : isMap
                        ? 'Draw another area, or clear a filter.'
                        : 'Try fewer words or clear a filter.'
                    : 'Add files with `castle ingest <folder>`, then reload this page.'
              }
              // Only while there are filters to clear: the search shown may
              // have had some that are cleared already.
              actions={
                hadFilters && hasFilters ? (
                  <Button label="Clear all" onClick={() => onFiltersChange(NO_FILTERS)} />
                ) : undefined
              }
            />
          )}
          {isFolders ? (
            <FolderView
              filters={filters}
              revision={retry}
              onSelect={onSelect}
              onFilterFolder={filterFolder}
              onStatus={setFolderStatus}
              picks={folderPicks}
              onPicksChange={setFolderPicks}
              onSignedOut={onSignedOut}
            />
          ) : isMap ? (
            // Shown even with no results: the areas searched stay on it, and
            // another can be drawn.
            <VStack gap={4}>
              <MapView
                hits={hits}
                areas={areas}
                onAreaChange={searchArea}
                selected={selected}
                onSelect={onSelect}
                onPick={setSpot}
              />
              {spot != null && (
                <VStack gap={2}>
                  <HStack gap={2} vAlign="center">
                    <StackItem size="fill">
                      <Heading level={2}>{count(spot.length)} files at this spot</Heading>
                    </StackItem>
                    <Button
                      label="Close"
                      variant="ghost"
                      size="sm"
                      onClick={() => setSpot(null)}
                    />
                  </HStack>
                  {/* Its files can be picked for a change to many, like the grid's. */}
                  <PhotoGrid hits={spot} onSelect={onSelect} picked={picked} onPick={pickAtSpot} />
                </VStack>
              )}
            </VStack>
          ) : hits.length === 0 ? null : view === 'grid' ? (
            <PhotoGrid hits={hits} onSelect={onSelect} picked={picked} onPick={pick} />
          ) : (
            <Table<Hit>
              data={hits}
              columns={columns}
              idKey="hash"
              plugins={{sort: sortPlugin, selection: selectionPlugin, tips: LIST_TIPS}}
              density={hasThumbnails ? 'balanced' : 'compact'}
              dividers="rows"
              hasHover
              verticalAlign="top"
            />
          )}
          {reply?.truncated === true && !isMap && (
            <HStack hAlign="center" paddingBlock={2}>
              <Button
                label={`Show ${PAGE} more`}
                isLoading={isLoading}
                onClick={() => setLimit(l => l + PAGE)}
              />
            </HStack>
          )}
        </VStack>
      </VStack>
    </LayoutContent>
  );

  return (
    <DetailFrame
      header={header}
      content={content}
      selected={selected}
      revision={revision}
      onSelect={onSelect}
      onFindNearby={latlon => {
        onSelect(null);
        // Like a circle drawn on the map: it replaces a box searched before.
        setLimit(PAGE);
        onFiltersChange({...filters, near: latlon, within: ''});
      }}
      onChanged={() => setRetry(r => r + 1)}
      onRemoved={removed}
      onSignedOut={onSignedOut}
    />
  );
}
