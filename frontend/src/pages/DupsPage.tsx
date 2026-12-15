import {useEffect, useMemo, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {ClickableCard} from '@astryxdesign/core/ClickableCard';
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
import type {Dup} from '../api';
import {DetailFrame} from '../components/DetailFrame';
import {LoadError} from '../components/LoadError';
import {Preview} from '../components/Preview';
import {GROUPS_PER_PAGE, MAX_THRESHOLD, similarHash, similarRoute} from '../dups';
import {bytes, count, splitPath} from '../format';
import {useLoad} from '../useLoad';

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
  const [revision, setRevision] = useState(0);
  const reload = () => setRevision(n => n + 1);
  const pending = draft != null;

  // Back and forward restore the slider. While dragging, unmount the old
  // results so useLoad aborts their request and late replies cannot appear.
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
            <Button label="Refresh" size="sm" isDisabled={pending} onClick={reload} />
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
              width="100%"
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
          {pending ? <Skeleton height={240} /> : route == null ? (
            <IdenticalFiles key={revision} onSelect={onSelect} onSignedOut={onSignedOut} />
          ) : (
            <SimilarPhotos
              key={`${hash}:${revision}`}
              {...route}
              onSelect={onSelect}
              onSignedOut={onSignedOut}
            />
          )}
        </LayoutContent>
      }
      selected={selected}
      onSelect={onSelect}
      onRemoved={reload}
      onSignedOut={onSignedOut}
    />
  );
}

type ResultsProps = Pick<Props, 'onSelect' | 'onSignedOut'>;

function IdenticalFiles({onSelect, onSignedOut}: ResultsProps) {
  const {data, error, reload} = useLoad(
    signal => fetchDups(LIMIT, signal),
    onSignedOut,
  );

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

  if (error != null) {
    return <LoadError error={error} onRetry={reload} />;
  } else if (data == null) {
    return <Skeleton height={240} />;
  } else if (data.length === 0) {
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
  threshold, offset, onSelect, onSignedOut,
}: ResultsProps & {threshold: number; offset: number}) {
  const {data, error, reload} = useLoad(
    signal => similarGroups(threshold, offset, signal),
    onSignedOut,
  );
  if (error != null) return <LoadError error={error} onRetry={reload} />;
  if (data == null) return <Skeleton height={240} />;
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
  return (
    <VStack gap={4}>
      <HStack gap={2} vAlign="center">
        <Text color="secondary">
          {data.total === 1 ? '1 group' : `Groups ${count(offset + 1)}–${count(end)} of ${count(data.total)}`}
        </Text>
        {offset > 0 && <Link href={similarHash(threshold, offset - GROUPS_PER_PAGE)}>Previous</Link>}
        {end < data.total && <Link href={similarHash(threshold, end)}>Next</Link>}
      </HStack>
      {data.groups.map(({total, photos}, index) => (
        <VStack key={photos[0].hash} gap={2}>
          <Heading level={2}>{`Group ${count(offset + index + 1)} · ${count(total)} photos`}</Heading>
          {total > photos.length && (
            <Text color="secondary">{`Showing the ${photos.length} largest files. ${count(total - photos.length)} omitted.`}</Text>
          )}
          <Grid columns={{minWidth: 156}} gap={2} width="100%">
            {photos.map(photo => {
              const [name] = splitPath(photo.sources[0]?.path ?? photo.hash);
              const detail = `${bytes(photo.size)} · ${photo.distance} ${photo.distance === 1 ? 'bit' : 'bits'} from first`;
              return (
                <ClickableCard
                  key={photo.hash}
                  label={`${name}, ${detail}`}
                  onClick={() => onSelect(photo.hash)}
                  padding={2}>
                  <VStack gap={1}>
                    <Preview hash={photo.hash} kind="image" mime={photo.mime} alt="" />
                    <Text maxLines={1}>{name}</Text>
                    <Text type="supporting" color="secondary" hasTabularNumbers>{detail}</Text>
                  </VStack>
                </ClickableCard>
              );
            })}
          </Grid>
        </VStack>
      ))}
    </VStack>
  );
}
