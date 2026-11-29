import {useEffect, useState} from 'react';
import {AspectRatio} from '@astryxdesign/core/AspectRatio';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Code} from '@astryxdesign/core/Code';
import {CodeBlock} from '@astryxdesign/core/CodeBlock';
import {Icon} from '@astryxdesign/core/Icon';
import {IconButton} from '@astryxdesign/core/IconButton';
import {Item} from '@astryxdesign/core/Item';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Lightbox} from '@astryxdesign/core/Lightbox';
import {Link} from '@astryxdesign/core/Link';
import {List} from '@astryxdesign/core/List';
import {MetadataList, MetadataListItem} from '@astryxdesign/core/MetadataList';
import {Section} from '@astryxdesign/core/Section';
import {Skeleton} from '@astryxdesign/core/Skeleton';
import {Heading, Text} from '@astryxdesign/core/Text';
import {Download, ExternalLink, X as CloseIcon} from 'lucide-react';
import {blob as fetchBlob, contentUrl, SignedOut} from '../api';
import type {Blob} from '../api';
import {bytes, splitPath, takenAt, unixDate} from '../format';
import {CorrectionForm, TagEditor} from './Annotations';

type Props = {
  hash: string;
  onClose: () => void;
  /** Search for photos taken near this one. */
  onFindNearby?: (latlon: string) => void;
  /** Its tags or corrections changed. */
  onChanged?: () => void;
  onSignedOut: () => void;
  /** In a bottom sheet, which brings its own top inset. */
  isCompact?: boolean;
};

/** What the browser can show of a blob; see `is_viewable` in src/web.rs. */
function previewOf(b: Blob): 'image' | 'video' | 'audio' | 'pdf' | null {
  const mime = b.mime ?? '';
  if (mime.startsWith('image/') && mime !== 'image/svg+xml') return 'image';
  if (mime.startsWith('video/')) return 'video';
  if (mime.startsWith('audio/')) return 'audio';
  if (mime === 'application/pdf') return 'pdf';
  return null;
}

export function BlobDetail({
  hash,
  onClose,
  onFindNearby,
  onChanged,
  onSignedOut,
  isCompact = false,
}: Props) {
  const [blob, setBlob] = useState<Blob | null>(null);
  const [isCorrecting, setIsCorrecting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [isLightboxOpen, setIsLightboxOpen] = useState(false);
  const [hasPreviewFailed, setHasPreviewFailed] = useState(false);

  useEffect(() => {
    const abort = new AbortController();
    setBlob(null);
    setError(null);
    setHasPreviewFailed(false);
    setIsCorrecting(false);
    fetchBlob(hash, abort.signal)
      .then(setBlob)
      .catch((e: unknown) => {
        if (abort.signal.aborted) return;
        if (e instanceof SignedOut) onSignedOut();
        else setError(e instanceof Error ? e.message : String(e));
      });
    return () => abort.abort();
  }, [hash, onSignedOut]);

  const header = (
    <HStack gap={2} vAlign="start">
      <StackItem size="fill">
        {blob == null ? (
          <Skeleton height={28} width="70%" />
        ) : (
          <Heading level={2} wordBreak="break-all">
            {blob.name}
          </Heading>
        )}
      </StackItem>
      <IconButton
        label="Close details"
        tooltip="Close"
        variant="ghost"
        size="sm"
        icon={<Icon icon={CloseIcon} size="sm" />}
        onClick={onClose}
      />
    </HStack>
  );

  if (error != null) {
    return (
      <Section variant="transparent" padding={4}>
        <VStack gap={4}>
          {header}
          <Banner status="error" title="Could not load this file" description={error} />
        </VStack>
      </Section>
    );
  }

  if (blob == null) {
    return (
      <Section variant="transparent" padding={4}>
        <VStack gap={4}>
          {header}
          <Skeleton height={200} />
          <Skeleton height={120} />
        </VStack>
      </Section>
    );
  }

  const preview = hasPreviewFailed ? null : previewOf(blob);
  const src = contentUrl(blob.hash);
  const changed = (b: Blob) => {
    setBlob(b);
    onChanged?.();
  };
  const found = blob.found;
  const foundLatlon =
    found?.lat != null && found.lon != null
      ? `${found.lat.toFixed(6)},${found.lon.toFixed(6)}`
      : null;
  const latlon =
    blob.lat != null && blob.lon != null
      ? `${blob.lat.toFixed(6)},${blob.lon.toFixed(6)}`
      : null;

  return (
    <VStack gap={0}>
      <Section
        variant="transparent"
        padding={4}
        paddingBlockStart={isCompact ? 0 : 4}>
        <VStack gap={4}>
          {header}
          <HStack gap={2}>
            <Button
              label="Download"
              size="sm"
              width="100%"
              icon={<Icon icon={Download} size="sm" />}
              href={contentUrl(blob.hash, true)}
            />
            {preview != null && (
              <Button
                label="Open in new tab"
                size="sm"
                width="100%"
                icon={<Icon icon={ExternalLink} size="sm" />}
                href={src}
                target="_blank"
                rel="noopener"
              />
            )}
          </HStack>

          {preview === 'image' && (
            <>
              <AspectRatio ratio={4 / 3} fit="contain">
                <img
                  src={src}
                  alt={blob.name}
                  onClick={() => setIsLightboxOpen(true)}
                  onError={() => setHasPreviewFailed(true)}
                />
              </AspectRatio>
              <Lightbox
                isOpen={isLightboxOpen}
                onOpenChange={setIsLightboxOpen}
                media={{src, alt: blob.name}}
                hasZoom
              />
            </>
          )}
          {preview === 'video' && (
            <AspectRatio ratio={16 / 9} fit="contain">
              <video
                src={src}
                controls
                preload="metadata"
                aria-label={blob.name}
                onError={() => setHasPreviewFailed(true)}
              />
            </AspectRatio>
          )}
          {preview === 'audio' && (
            <audio src={src} controls preload="metadata" aria-label={blob.name} />
          )}
          {preview === 'pdf' && (
            <AspectRatio ratio={3 / 4} fit="contain">
              <iframe src={src} title={blob.name} />
            </AspectRatio>
          )}
        </VStack>
      </Section>

      <Section variant="transparent" padding={4} dividers={['top']}>
        <VStack gap={2}>
          <Heading level={3}>Tags</Heading>
          <TagEditor blob={blob} onBlobChange={changed} onSignedOut={onSignedOut} />
        </VStack>
      </Section>

      <Section variant="transparent" padding={4} dividers={['top']}>
        <VStack gap={4}>
          {isCorrecting && (
            <CorrectionForm
              blob={blob}
              onBlobChange={changed}
              onSignedOut={onSignedOut}
              onDone={() => setIsCorrecting(false)}
            />
          )}
          <MetadataList>
            <MetadataListItem label="Size">
              {bytes(blob.size)} ({blob.size.toLocaleString()} bytes)
            </MetadataListItem>
            <MetadataListItem label="Type">{blob.mime ?? blob.kind}</MetadataListItem>
            {blob.taken_at != null && (
              <MetadataListItem label="Taken">
                {takenAt(blob.taken_at)}
                {blob.taken_source === 'filename' ? ' (from the file name)' : ''}
                {blob.taken_source === 'corrected'
                  ? found?.taken_at != null
                    ? ` (set by hand; the file says ${takenAt(found.taken_at)})`
                    : ' (set by hand)'
                  : ''}
              </MetadataListItem>
            )}
            {blob.camera != null && (
              <MetadataListItem label="Camera">{blob.camera}</MetadataListItem>
            )}
            {latlon != null && (
              <MetadataListItem label="Location">
                <VStack gap={1}>
                  <Text hasTabularNumbers>{latlon}</Text>
                  {blob.location_corrected && (
                    <Text type="supporting" color="secondary">
                      {foundLatlon != null
                        ? `Set by hand; the file says ${foundLatlon}`
                        : 'Set by hand'}
                    </Text>
                  )}
                  <HStack gap={3} wrap="wrap">
                    {onFindNearby != null && (
                      <Link onClick={() => onFindNearby(latlon)}>Find nearby</Link>
                    )}
                    <Link
                      href={`https://www.openstreetmap.org/?mlat=${blob.lat}&mlon=${blob.lon}#map=15/${blob.lat}/${blob.lon}`}
                      isExternalLink>
                      Map
                    </Link>
                  </HStack>
                </VStack>
              </MetadataListItem>
            )}
            <MetadataListItem label="Ingested">{unixDate(blob.first_seen)}</MetadataListItem>
            <MetadataListItem label="Hash">
              <Code>{blob.hash}</Code>
            </MetadataListItem>
          </MetadataList>
          {!isCorrecting && (
            <Link onClick={() => setIsCorrecting(true)}>Correct date or location</Link>
          )}
        </VStack>
      </Section>

      <Section variant="transparent" padding={4} dividers={['top']}>
        <VStack gap={2}>
          <Heading level={3}>
            {blob.sources.length === 1
              ? 'Ingested from'
              : `Ingested from ${blob.sources.length} paths`}
          </Heading>
          <List density="compact" edge="flush">
            {blob.sources.map(s => {
              const [name, dir] = splitPath(s.path);
              return (
                <Item
                  key={`${s.device}:${s.path}`}
                  as="li"
                  label={name}
                  description={`${s.device}:${dir}`}
                  descriptionLines={2}
                />
              );
            })}
          </List>
        </VStack>
      </Section>

      {blob.text != null && (
        <Section variant="transparent" padding={4} dividers={['top']}>
          <VStack gap={2}>
            <Heading level={3}>Text</Heading>
            <CodeBlock
              code={blob.text + (blob.text_truncated ? '\n…' : '')}
              hasLanguageLabel={false}
              isWrapped
              maxHeight={480}
              width="100%"
              size="sm"
            />
          </VStack>
        </Section>
      )}
    </VStack>
  );
}
