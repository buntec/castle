import {useEffect, useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {Grid} from '@astryxdesign/core/Grid';
import {EmptyState} from '@astryxdesign/core/EmptyState';
import {
  HStack,
  LayoutContent,
  LayoutHeader,
  StackItem,
  VStack,
} from '@astryxdesign/core/Layout';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {Link} from '@astryxdesign/core/Link';
import {Section} from '@astryxdesign/core/Section';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Slider} from '@astryxdesign/core/Slider';
import {Skeleton} from '@astryxdesign/core/Skeleton';
import {Table, pixel, proportional} from '@astryxdesign/core/Table';
import type {TableColumn} from '@astryxdesign/core/Table';
import {Heading, Text} from '@astryxdesign/core/Text';
import {dups as fetchDups, similarGroups} from '../api';
import type {Dup, SimilarPage, SimilarPhoto} from '../api';
import {BulkActions} from '../components/BulkActions';
import {PickCard} from '../components/PhotoGrid';
import {DetailFrame} from '../components/DetailFrame';
import {LoadError} from '../components/LoadError';
import {Preview} from '../components/Preview';
import {
  GROUPS_PER_PAGE,
  MAX_THRESHOLD,
  lastOffset,
  photoFolder,
  selectOthers,
  similarHash,
  similarRoute,
  visiblePicks,
  photoSelection,
} from '../dups';
import {bytes, count, splitPath, takenAt} from '../format';
import {useLoad} from '../useLoad';
import {usePicks} from '../usePicks';

const LIMIT = 500;

type Props = {
  selected: string | null;
  onSelect: (hash: string | null) => void;
  onSignedOut: () => void;
};

export function DupsPage({hash, selected, onSelect, onSignedOut}: Props & {hash: string}) {
  const route = similarRoute(hash);
  const threshold = route?.threshold;
  const [draft, setDraft] = useState<number | null>(null);
  const pending = draft != null;
  // Removing a bridge can split a group. Hide stale tiles and counts until
  // regrouping finishes, even when a failed delete may have removed files.
  const [removal, setRemoval] = useState(0);
  const {data, error, reload, isLoading} = useLoad<Dup[] | SimilarPage>(
    signal => route == null
      ? fetchDups(LIMIT, signal)
      : similarGroups(route.threshold, route.offset, signal),
    onSignedOut,
    pending ? null : `${hash}:${removal}`,
  );

  useEffect(() => setDraft(null), [hash]);
  useEffect(() => {
    if (draft == null) return;
    const timer = window.setTimeout(() => {
      if (window.location.hash !== hash) return;
      // Even crossing the original value during a drag waits for a pause.
      if (draft === threshold) setDraft(null);
      else window.location.hash = similarHash(draft);
    }, 350);
    return () => window.clearTimeout(timer);
  }, [draft, threshold, hash]);

  const {picked, setPicked, setAnchor, pickIn, clearPicked} = usePicks<SimilarPhoto>();
  const [revision, setRevision] = useState(0);
  const page = Array.isArray(data) ? null : data;
  const offset = route?.offset;
  const selection = photoSelection(page?.groups, picked);
  useEffect(clearPicked, [hash, clearPicked]);
  useEffect(() => {
    if (page == null || offset == null) return;
    setPicked(p => visiblePicks(p, page.groups));
    setAnchor(null);
    if (offset > lastOffset(page.total)) {
      window.location.replace(similarHash(threshold, lastOffset(page.total)));
    }
  }, [page, offset, threshold, setPicked, setAnchor]);

  const removed = (hashes: string[]) => {
    const gone = new Set(hashes);
    if (selected != null && gone.has(selected)) onSelect(null);
    setPicked(p => new Set([...p].filter(h => !gone.has(h))));
    setAnchor(null);
    if (route == null) reload();
    else setRemoval(n => n + 1);
  };

  const header = (
    <LayoutHeader hasDivider label="Duplicates">
      <Section variant="transparent" padding={4}>
        <VStack gap={2}>
          <HStack gap={3} vAlign="center">
            <StackItem size="fill">
              <HStack gap={1} vAlign="center">
                <Heading level={1}>Duplicates</Heading>
                <InfoTip
                  label="About Duplicates"
                  content={route == null
                    ? "Content ingested from more than one path, stored once. Most space saved first."
                    : "Largest groups first, largest file first. Bits measure difference from the first photo. Matches can form chains, so this distance may exceed the threshold."}
                />
              </HStack>
            </StackItem>
            <Button label="Refresh" size="sm" isDisabled={pending} isLoading={isLoading} onClick={reload} />
          </HStack>
          <SegmentedControl
            label="Compare"
            value={route == null ? 'identical' : 'similar'}
            onChange={mode => {
              window.location.hash = mode === 'similar' ? similarHash() : '#/dups';
            }}>
            <SegmentedControlItem value="identical" label="Identical files" />
            <SegmentedControlItem value="similar" label="Similar photos" />
          </SegmentedControl>
          {threshold != null && (
            <Slider
              label="Similarity threshold"
              labelTooltip="Lower is stricter. Try 4 for resizes and re-encodes, or 10–12 for crops and edits with more unrelated matches."
              min={0}
              max={MAX_THRESHOLD}
              marks={[{value: 0, label: 'Stricter'}, {value: MAX_THRESHOLD, label: 'Looser'}]}
              valueDisplay="text"
              value={draft ?? threshold}
              onChange={setDraft}
              width="min(100%, 30rem)"
            />
          )}
        </VStack>
      </Section>
    </LayoutHeader>
  );

  return (
    <DetailFrame
      header={header}
      content={
        <LayoutContent role="main" padding={4} label="Duplicates">
          <VStack gap={3}>
            {route != null && (
              <BulkActions
                selected={selection.selected.map(p => ({...p, paths: p.sources.map(s => s.path)}))}
                selectionKey={hash}
                isRefreshing={isLoading}
                wholeGroups={selection.wholeGroups}
                hasResults={!!page?.groups.length}
                onClearSelection={clearPicked}
                onChanged={hashes => {
                  if (selected != null && hashes.includes(selected)) setRevision(r => r + 1);
                  reload();
                }}
                onRemoved={removed}
                onSignedOut={onSignedOut}
              />
            )}
            {error != null ? (
              <LoadError error={error} onRetry={reload} />
            ) : data == null ? (
              <Skeleton height={240} />
            ) : Array.isArray(data) ? (
              <IdenticalFiles data={data} onSelect={onSelect} />
            ) : route != null && (
              <SimilarPhotos
                {...route}
                data={data}
                onSelect={onSelect}
                picked={picked}
                pickIn={pickIn}
                onOthers={(photos, keep) => {
                  setPicked(p => selectOthers(p, photos, keep));
                  setAnchor(null);
                }}
              />
            )}
          </VStack>
        </LayoutContent>
      }
      selected={selected}
      onSelect={onSelect}
      revision={revision}
      onChanged={route == null ? undefined : reload}
      onRemoved={removed}
      onSignedOut={onSignedOut}
    />
  );
}

type ResultsProps<T> = {data: T; onSelect: Props['onSelect']};

function IdenticalFiles({data, onSelect}: ResultsProps<Dup[]>) {
  const columns = useMemo<TableColumn<Dup>[]>(
    () => [
      {
        key: 'paths',
        header: 'File',
        width: proportional(3, {minWidth: 280}),
        renderCell: d => {
          const [name] = splitPath(d.sources[0]?.path ?? d.hash);
          return (
            <VStack gap={0.5}>
              <Link onClick={() => onSelect(d.hash)} weight="medium">
                {name}
              </Link>
              {d.sources.map(s => (
                <Text
                  key={`${s.device}:${s.path}:${s.path_hex ?? ''}`}
                  type="supporting"
                  color="secondary"
                  maxLines={1}>
                  {`${s.device}:${s.path}`}
                </Text>
              ))}
            </VStack>
          );
        },
      },
      {
        key: 'copies',
        header: 'Copies',
        width: pixel(90),
        align: 'end',
        renderCell: d => <Text hasTabularNumbers>{d.copies}</Text>,
      },
      {
        key: 'size',
        header: 'Size',
        width: pixel(100),
        align: 'end',
        renderCell: d => <Text hasTabularNumbers>{bytes(d.size)}</Text>,
      },
      {
        key: 'wasted',
        header: 'Saved',
        width: pixel(100),
        align: 'end',
        renderCell: d => <Text hasTabularNumbers>{bytes((d.copies - 1) * d.size)}</Text>,
      },
    ],
    [onSelect],
  );

  if (data.length === 0) {
    return (
      <EmptyState
        title="No duplicates"
        description="Every file in the store was ingested from one path."
      />
    );
  } else {
    return (
      <VStack gap={2}>
        <Text color="secondary">
          {data.length === LIMIT
            ? `The ${count(LIMIT)} duplicates that save the most space`
            : `${count(data.length)} duplicated files`}
        </Text>
        <Table<Dup>
          data={data}
          columns={columns}
          idKey="hash"
          dividers="rows"
          hasHover
          verticalAlign="top"
        />
      </VStack>
    );
  }
}

function SimilarPhotos({
  threshold, offset, onSelect, data, picked, pickIn, onOthers,
}: ResultsProps<SimilarPage> & {
  threshold: number;
  offset: number;
  picked: ReadonlySet<string>;
  pickIn: (photos: SimilarPhoto[]) => (photo: SimilarPhoto, value: boolean) => void;
  onOthers: (photos: SimilarPhoto[], keep: string) => void;
}) {
  if (data.total === 0) {
    return (
      <EmptyState
        title="No similar photos"
        description={threshold < MAX_THRESHOLD
          ? "Try a higher threshold for looser matches."
          : "No photos match even at the loosest threshold."}
      />
    );
  }
  if (data.groups.length === 0) {
    return <Link href={similarHash(threshold)}>No groups on this page. Show the first page</Link>;
  }
  const end = offset + data.groups.length;
  const pager = (
    <HStack gap={2} vAlign="center">
      <Text color="secondary">
        {data.total === 1 ? '1 group' : `Groups ${count(offset + 1)}–${count(end)} of ${count(data.total)}`}
      </Text>
      {offset > 0 && <Link href={similarHash(threshold, offset - GROUPS_PER_PAGE)}>Previous</Link>}
      {end < data.total && <Link href={similarHash(threshold, offset + GROUPS_PER_PAGE)}>Next</Link>}
    </HStack>
  );
  return (
    <VStack gap={4}>
      {pager}
      {data.groups.map(({total, photos}, index) => (
        <VStack key={photos[0].hash} gap={2}>
          <Heading level={2}>{`Group ${count(offset + index + 1)} · ${count(total)} photos`}</Heading>
          {total > photos.length && (
            <Text color="secondary">{`Showing the ${photos.length} largest files. ${count(total - photos.length)} omitted. Select others applies only to the photos shown.`}</Text>
          )}
          <Grid columns={{minWidth: 156}} gap={2} width="100%">
            {photos.map(photo => {
              const path = photo.sources[0]?.path ?? photo.hash;
              const [name, folder] = splitPath(path);
              const detail = `${bytes(photo.size)} · ${photo.distance} ${photo.distance === 1 ? 'bit' : 'bits'} from first`;
              const extra = photo.path_count - 1;
              const metadata = [
                photo.taken_at == null ? 'No date' : takenAt(photo.taken_at),
                photo.has_location && 'Location',
                photo.tags.length > 0 && 'Tagged',
                extra > 0 && `+${count(extra)} ${extra === 1 ? 'path' : 'paths'}`,
              ].filter(Boolean).join(' · ');
              const isPicked = picked.has(photo.hash);
              const pick = pickIn(photos);
              return (
                <PickCard
                  key={photo.hash}
                  label={`${path}, ${detail}, ${metadata}`}
                  isPicked={isPicked}
                  onToggle={() => pick(photo, !isPicked)}
                  onOpen={() => onSelect(photo.hash)}>
                  <VStack gap={1} height="100%">
                    <Preview hash={photo.hash} kind="image" mime={photo.mime} fit="contain" alt="" />
                    <HStack gap={1} vAlign="center">
                      <CheckboxInput
                        label={`Select ${path}`}
                        isLabelHidden
                        size="sm"
                        value={isPicked}
                        onChange={value => pick(photo, value)}
                      />
                      <StackItem size="fill">
                        <Text maxLines={1}>{name}</Text>
                      </StackItem>
                    </HStack>
                    {folder && (
                      <Text type="supporting" color="secondary" maxLines={1}>
                        {photoFolder(folder)}
                      </Text>
                    )}
                    <Text type="supporting" color="secondary" hasTabularNumbers>{detail}</Text>
                    <StackItem size="fill">
                      <Text type="supporting" color="secondary">
                        {metadata}
                      </Text>
                    </StackItem>
                    <Button
                      label={`Select others, keeping ${path}`}
                      size="sm"
                      onClick={() => onOthers(photos, photo.hash)}>
                      Select others
                    </Button>
                  </VStack>
                </PickCard>
              );
            })}
          </Grid>
        </VStack>
      ))}
      {data.total > GROUPS_PER_PAGE && pager}
    </VStack>
  );
}
