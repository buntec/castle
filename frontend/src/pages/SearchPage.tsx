import {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {EmptyState} from '@astryxdesign/core/EmptyState';
import {Icon} from '@astryxdesign/core/Icon';
import {
  HStack,
  LayoutContent,
  LayoutHeader,
  StackItem,
  VStack,
} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {ProgressBar} from '@astryxdesign/core/ProgressBar';
import {Section} from '@astryxdesign/core/Section';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Selector} from '@astryxdesign/core/Selector';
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
  LayoutGrid,
  List as ListIcon,
  Search as SearchIcon,
} from 'lucide-react';
import {
  ApiError,
  DEFAULT_SORT,
  find,
  hasAnyFilter,
  KINDS,
  NO_FILTERS,
  SignedOut,
  SORT_KEYS,
} from '../api';
import type {Filters, FindReply, Hit, Kind, Sort, SortKey} from '../api';
import {BulkActions} from '../components/BulkActions';
import {DetailFrame} from '../components/DetailFrame';
import {PhotoGrid} from '../components/PhotoGrid';
import {Preview} from '../components/Preview';
import {bytes, count, splitPath, takenAt} from '../format';
import {tagItem, tagSource} from '../tagSource';

const PAGE = 100;
/** Typing pauses this long before a search runs. */
const DEBOUNCE_MS = 250;

type Props = {
  filters: Filters;
  onFiltersChange: (filters: Filters) => void;
  selected: string | null;
  onSelect: (hash: string | null) => void;
  view: ResultView;
  onViewChange: (view: ResultView) => void;
  sort: Sort;
  onSortChange: (sort: Sort) => void;
  onSignedOut: () => void;
};

export type ResultView = 'list' | 'grid';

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

export function SearchPage({
  filters,
  onFiltersChange,
  selected,
  onSelect,
  view,
  onViewChange,
  sort,
  onSortChange,
  onSignedOut,
}: Props) {
  const [limit, setLimit] = useState(PAGE);
  // The rows on screen and the sort the server applied to them. Until a
  // request for a new sort succeeds, the headers keep describing these rows.
  const [shown, setShown] = useState<{reply: FindReply; sort: Sort} | null>(null);
  const reply = shown?.reply ?? null;
  const [error, setError] = useState<ApiError | null>(null);
  const [isLoading, setIsLoading] = useState(false);
  const [retry, setRetry] = useState(0);
  // Files picked for a change to many at once, and the last one picked or
  // unpicked, where a Shift-click range starts.
  const [picked, setPicked] = useState<ReadonlySet<string>>(() => new Set());
  const [anchor, setAnchor] = useState<string | null>(null);
  const isShiftHeld = useShiftHeld();
  // Bumped when files changed, so that open details are loaded again.
  const [revision, setRevision] = useState(0);

  // Another search: the picked files may not be in it.
  useEffect(() => {
    setPicked(new Set());
    setAnchor(null);
  }, [filters]);

  const set = <K extends keyof Filters>(key: K, value: Filters[K]) => {
    setLimit(PAGE);
    onFiltersChange({...filters, [key]: value});
  };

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
    const abort = new AbortController();
    setIsLoading(true);
    const timer = window.setTimeout(() => {
      find(filters, sort, limit, abort.signal)
        .then(r => {
          setShown({reply: r, sort});
          setError(null);
          // Only files on screen stay picked: a change goes to what is seen.
          const onScreen = new Set(r.hits.map(h => h.hash));
          setPicked(p => (p.size === 0 ? p : new Set([...p].filter(h => onScreen.has(h)))));
        })
        .catch((e: unknown) => {
          if (abort.signal.aborted) return;
          if (e instanceof SignedOut) onSignedOut();
          else setError(e instanceof ApiError ? e : new ApiError(0, String(e)));
        })
        .finally(() => {
          if (!abort.signal.aborted) setIsLoading(false);
        });
    }, DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      abort.abort();
    };
  }, [filters, sort, limit, retry, onSignedOut]);

  const hasFilters = hasAnyFilter(filters);
  const hits = useMemo(() => reply?.hits ?? [], [reply]);

  const pick = useCallback(
    (hit: Hit, isPicked: boolean) => {
      const from = anchor == null ? -1 : hits.findIndex(h => h.hash === anchor);
      const to = hits.findIndex(h => h.hash === hit.hash);
      const range =
        isShiftHeld.current && from >= 0 && to >= 0
          ? hits.slice(Math.min(from, to), Math.max(from, to) + 1)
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
    [anchor, hits, isShiftHeld],
  );
  const pickAll = (isPicked: boolean) => {
    setPicked(isPicked ? new Set(hits.map(h => h.hash)) : new Set());
    setAnchor(null);
  };
  const clearPicked = useCallback(() => {
    setPicked(new Set());
    setAnchor(null);
  }, []);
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
      {
        key: 'preview',
        header: '',
        // A 64px preview; the cell adds its padding.
        width: pixel(92),
        renderCell: hit => <Preview hash={hit.hash} kind={hit.kind} mime={hit.mime} alt="" />,
      },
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
        header: 'Taken',
        sortable: true,
        width: pixel(180),
        renderCell: hit => <Text hasTabularNumbers>{takenAt(hit.taken_at)}</Text>,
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
    [onSelect, filterByTag],
  );

  const header = (
    <LayoutHeader hasDivider label="Search">
      <VStack gap={0}>
        {isLoading && <ProgressBar label="Searching" isLabelHidden isIndeterminate />}
        <Section variant="transparent" padding={4}>
          <VStack gap={3}>
            <HStack gap={3} vAlign="end" wrap="wrap">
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
              <CheckboxInput
                label="Without text"
                description="Files with no searchable text, such as scans"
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
            <HStack gap={3} wrap="wrap" vAlign="end">
              <TextInput
                label="Path contains"
                size="sm"
                labelTooltip="Part of a path a file was ingested from, e.g. taxes/2021. Not case-sensitive."
                value={filters.path}
                onChange={v => set('path', v)}
                hasClear
                width={200}
              />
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
                onChange={items => set('tags', items.map(i => i.label))}
                hasEntriesOnFocus
                emptySearchText="No such tag"
                width={220}
              />
              <TextInput
                label="Taken from"
                size="sm"
                labelTooltip="Capture time on or after this date: 2019, 2019-06 or 2019-06-01"
                value={filters.after}
                onChange={v => set('after', v)}
                hasClear
                width={130}
              />
              <TextInput
                label="Taken before"
                size="sm"
                labelTooltip="Capture time before this date: 2019, 2019-07 or 2019-07-01"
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
              {hasFilters && (
                <Button
                  label="Clear all"
                  variant="ghost"
                  size="sm"
                  onClick={() => onFiltersChange(NO_FILTERS)}
                />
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
          hasResults={hits.length > 0}
          onClearSelection={clearPicked}
          onChanged={changed => {
            setRetry(r => r + 1);
            // Open details load again only if their file changed.
            if (selected != null && changed.includes(selected)) setRevision(r => r + 1);
          }}
          onSignedOut={onSignedOut}
        />
        {error != null && (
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
        {reply != null && hits.length === 0 ? (
          <EmptyState
            icon={<Icon icon={SearchIcon} size="lg" />}
            title={hasFilters ? 'No files match' : 'The store is empty'}
            description={
              hasFilters
                ? reply.near_place != null && error == null
                  ? // A name can mean several places: say which one was searched.
                    `Searched near ${reply.near_place}. Try a larger radius, fewer words or clear a filter.`
                  : 'Try fewer words or clear a filter.'
                : 'Add files with `castle ingest <folder>`, then reload this page.'
            }
            actions={
              hasFilters ? (
                <Button label="Clear all" onClick={() => onFiltersChange(NO_FILTERS)} />
              ) : undefined
            }
          />
        ) : (
          reply != null && (
            <VStack gap={2}>
              {/* Wraps in a narrow pane instead of squeezing the controls. */}
              <HStack gap={3} vAlign="center" wrap="wrap">
                <StackItem size="fill">
                  <Heading level={1}>
                    {reply.truncated
                      ? `First ${count(hits.length)} matches`
                      : `${count(hits.length)} ${hits.length === 1 ? 'file' : 'files'}`}
                  </Heading>
                </StackItem>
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
                {view === 'grid' && (
                  <CheckboxInput
                    label="Select all"
                    size="sm"
                    value={isAllPicked ? true : pickedHits.length > 0 ? 'indeterminate' : false}
                    onChange={pickAll}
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
                </SegmentedControl>
              </HStack>
              {/* A name can mean several places: say which one was searched,
                  unless the search shown is not the one in the filters. */}
              {reply.near_place != null && error == null && (
                <Text type="supporting" color="secondary">
                  Near {reply.near_place}
                </Text>
              )}
              {view === 'grid' ? (
                <PhotoGrid hits={hits} onSelect={onSelect} picked={picked} onPick={pick} />
              ) : (
                <Table<Hit>
                  data={hits}
                  columns={columns}
                  idKey="hash"
                  plugins={{sort: sortPlugin, selection: selectionPlugin}}
                  density="balanced"
                  dividers="rows"
                  hasHover
                  verticalAlign="top"
                />
              )}
              {reply.truncated && (
                <HStack hAlign="center" paddingBlock={2}>
                  <Button
                    label={`Show ${PAGE} more`}
                    isLoading={isLoading}
                    onClick={() => setLimit(l => l + PAGE)}
                  />
                </HStack>
              )}
            </VStack>
          )
        )}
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
        set('near', latlon);
      }}
      onChanged={() => setRetry(r => r + 1)}
      onSignedOut={onSignedOut}
    />
  );
}
