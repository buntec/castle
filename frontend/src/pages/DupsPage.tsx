import {useMemo} from 'react';
import {Button} from '@astryxdesign/core/Button';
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
import {Skeleton} from '@astryxdesign/core/Skeleton';
import {Table, pixel, proportional} from '@astryxdesign/core/Table';
import type {TableColumn} from '@astryxdesign/core/Table';
import {Heading, Text} from '@astryxdesign/core/Text';
import {dups as fetchDups} from '../api';
import type {Dup} from '../api';
import {DetailFrame} from '../components/DetailFrame';
import {LoadError} from '../components/LoadError';
import {bytes, count, splitPath} from '../format';
import {useLoad} from '../useLoad';

const LIMIT = 500;

type Props = {
  selected: string | null;
  onSelect: (hash: string | null) => void;
  onSignedOut: () => void;
};

export function DupsPage({selected, onSelect, onSignedOut}: Props) {
  const {data, error, reload, isLoading} = useLoad(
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

  const header = (
    <LayoutHeader hasDivider label="Duplicates">
      <Section variant="transparent" padding={4}>
        <HStack gap={3} vAlign="center">
          <StackItem size="fill">
            <HStack gap={1} vAlign="center">
              <Heading level={1}>Duplicates</Heading>
              <InfoTip
                label="About Duplicates"
                content="Content ingested from more than one path, stored once. Most space saved first."
              />
            </HStack>
          </StackItem>
          <Button label="Refresh" size="sm" isLoading={isLoading} onClick={reload} />
        </HStack>
      </Section>
    </LayoutHeader>
  );

  let body;
  if (error != null) {
    body = <LoadError error={error} onRetry={reload} />;
  } else if (data == null) {
    body = <Skeleton height={240} />;
  } else if (data.length === 0) {
    body = (
      <EmptyState
        title="No duplicates"
        description="Every file in the store was ingested from one path."
      />
    );
  } else {
    body = (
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

  return (
    <DetailFrame
      header={header}
      content={
        <LayoutContent role="main" padding={4} label="Duplicates">
          {body}
        </LayoutContent>
      }
      selected={selected}
      onSelect={onSelect}
      onRemoved={reload}
      onSignedOut={onSignedOut}
    />
  );
}
