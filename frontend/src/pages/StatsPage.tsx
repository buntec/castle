import {useMemo} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Layout, LayoutContent, VStack} from '@astryxdesign/core/Layout';
import {Link} from '@astryxdesign/core/Link';
import {MetadataList, MetadataListItem} from '@astryxdesign/core/MetadataList';
import {Section} from '@astryxdesign/core/Section';
import {Skeleton} from '@astryxdesign/core/Skeleton';
import {Table, pixel, proportional} from '@astryxdesign/core/Table';
import type {TableColumn} from '@astryxdesign/core/Table';
import {Heading, Text} from '@astryxdesign/core/Text';
import {HStack, StackItem} from '@astryxdesign/core/Layout';
import {stats as fetchStats} from '../api';
import type {Group, Kind} from '../api';
import {LoadError} from '../components/LoadError';
import {bytes, count, percent} from '../format';
import {useLoad} from '../useLoad';

type Props = {
  onSignedOut: () => void;
  /** Search for one kind, or one MIME type. */
  onShowKind: (kind: Kind) => void;
  onShowMime: (mime: string) => void;
  /** Search for documents without text. */
  onShowWithoutText: () => void;
};

export function StatsPage({onSignedOut, onShowKind, onShowMime, onShowWithoutText}: Props) {
  const {data: s, error, reload, isLoading} = useLoad(fetchStats, onSignedOut);

  const groupColumns = (onOpen: (name: string) => void, header: string) =>
    [
      {
        key: 'name',
        header,
        width: proportional(2, {minWidth: 160}),
        renderCell: (g: Group) =>
          g.name === 'unknown' ? (
            <Text color="secondary">unknown</Text>
          ) : (
            <Link onClick={() => onOpen(g.name)}>{g.name}</Link>
          ),
      },
      {
        key: 'count',
        header: 'Files',
        width: pixel(120),
        align: 'end',
        renderCell: (g: Group) => <Text hasTabularNumbers>{count(g.count)}</Text>,
      },
      {
        key: 'bytes',
        header: 'Size',
        width: pixel(120),
        align: 'end',
        renderCell: (g: Group) => <Text hasTabularNumbers>{bytes(g.bytes)}</Text>,
      },
    ] satisfies TableColumn<Group>[];

  const kindColumns = useMemo(
    () => groupColumns(name => onShowKind(name as Kind), 'Kind'),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [onShowKind],
  );
  const mimeColumns = useMemo(
    () => groupColumns(onShowMime, 'Type'),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [onShowMime],
  );

  let body;
  if (error != null) {
    body = <LoadError error={error} onRetry={reload} />;
  } else if (s == null) {
    body = (
      <VStack gap={4}>
        <Skeleton height={120} />
        <Skeleton height={240} />
      </VStack>
    );
  } else {
    const dupBytes = s.source_bytes - s.blob_bytes;
    body = (
      <VStack gap={6}>
        <Section variant="transparent" padding={0}>
          <VStack gap={3}>
            <Heading level={2}>Storage</Heading>
            <MetadataList>
              <MetadataListItem label="Ingested files">
                {count(s.sources)} · {bytes(s.source_bytes)}
              </MetadataListItem>
              <MetadataListItem label="Stored">
                {count(s.blobs)} · {bytes(s.blob_bytes)}
              </MetadataListItem>
              <MetadataListItem label="Duplicates">
                {count(s.sources - s.blobs)} · {bytes(dupBytes)} (
                {percent(dupBytes, s.source_bytes)} of bytes)
              </MetadataListItem>
            </MetadataList>
          </VStack>
        </Section>

        <Section variant="transparent" padding={0}>
          <VStack gap={3}>
            <Heading level={2}>By kind</Heading>
            <Table<Group> data={s.by_kind} columns={kindColumns} idKey="name" dividers="rows" />
          </VStack>
        </Section>

        <Section variant="transparent" padding={0}>
          <VStack gap={3}>
            <Heading level={2}>Metadata</Heading>
            <MetadataList>
              <MetadataListItem label="Photos with a capture time">
                {count(s.images.with_time)} of {count(s.images.count)} (
                {count(s.images.time_from_name)} from the file name)
              </MetadataListItem>
              <MetadataListItem label="Photos with a location">
                {count(s.images.with_gps)} of {count(s.images.count)}
              </MetadataListItem>
              <MetadataListItem label="Videos with a capture time">
                {count(s.videos.with_time)} of {count(s.videos.count)} (
                {count(s.videos.time_from_name)} from the file name)
              </MetadataListItem>
              <MetadataListItem label="Videos with a location">
                {count(s.videos.with_gps)} of {count(s.videos.count)}
              </MetadataListItem>
              <MetadataListItem label="Documents with text">
                {count(s.documents_with_text)} of {count(s.documents)}
                {s.documents > s.documents_with_text && (
                  <>
                    {' '}
                    (<Link onClick={onShowWithoutText}>
                      {count(s.documents - s.documents_with_text)} without
                    </Link>
                    )
                  </>
                )}
              </MetadataListItem>
              <MetadataListItem label="Documents with a date">
                {count(s.documents_with_date)} of {count(s.documents)} (
                {count(s.documents_date_from_name)} from the file name)
              </MetadataListItem>
              <MetadataListItem label="Text files indexed">
                {count(s.texts_indexed)} of {count(s.texts)}
              </MetadataListItem>
            </MetadataList>
          </VStack>
        </Section>

        <Section variant="transparent" padding={0}>
          <VStack gap={3}>
            <Heading level={2}>Largest types</Heading>
            <Table<Group> data={s.top_types} columns={mimeColumns} idKey="name" dividers="rows" />
          </VStack>
        </Section>
      </VStack>
    );
  }

  return (
    <Layout
      height="fill"
      contentWidth={960}
      content={
        <LayoutContent role="main" padding={6} label="Statistics">
          <VStack gap={6}>
            <HStack gap={3} vAlign="center">
              <StackItem size="fill">
                <Heading level={1}>Statistics</Heading>
              </StackItem>
              <Button label="Refresh" size="sm" isLoading={isLoading} onClick={reload} />
            </HStack>
            {body}
          </VStack>
        </LayoutContent>
      }
    />
  );
}
