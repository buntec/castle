import {useEffect, useState} from 'react';
import {AspectRatio} from '@astryxdesign/core/AspectRatio';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {ClickableCard} from '@astryxdesign/core/ClickableCard';
import {Code} from '@astryxdesign/core/Code';
import {CodeBlock} from '@astryxdesign/core/CodeBlock';
import {Grid} from '@astryxdesign/core/Grid';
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
import {Download, ExternalLink, Trash2, X as CloseIcon} from 'lucide-react';
import {blob as fetchBlob, contentUrl, hasThumbnail, SignedOut, thumbnailUrl} from '../api';
import type {Blob} from '../api';
import {audioDetails, bytes, splitPath, takenAt, takenLabel, unixDate} from '../format';
import {removeAllowed} from '../remove';
import {CorrectionForm, TagEditor} from './Annotations';
import {OcrSection} from './Ocr';
import {Preview} from './Preview';

type Props = {
  hash: string;
  onClose: () => void;
  onExport: (blob: Pick<Blob, 'hash' | 'name'>) => void;
  /** Show another file's details, such as a similar photo's. */
  onSelect?: (hash: string) => void;
  /** Search for photos taken near this one. */
  onFindNearby?: (latlon: string) => void;
  /** Its tags or corrections changed. */
  onChanged?: () => void;
  /** Asks to remove it from the store. Without this, it cannot be removed here. */
  onDelete?: (blob: Blob) => void;
  onSignedOut: () => void;
  /** In a bottom sheet, which brings its own top inset. */
  isCompact?: boolean;
};

/** Photos every browser shows. Others (HEIC, TIFF, RAW) show their preview. */
const BROWSER_IMAGES = new Set([
  'image/jpeg',
  'image/png',
  'image/gif',
  'image/webp',
  'image/avif',
  'image/bmp',
]);

/** What did not load: the file itself, then its preview too. */
type Failed = 'content' | 'preview' | null;

type View = {
  as: 'image' | 'video' | 'audio' | 'pdf';
  src: string;
  /** A video's first look before it plays. */
  poster?: string;
  /** Shows castle's preview, not the file. */
  isPreview?: boolean;
};

/**
 * What the browser can show of a blob (see `is_viewable` in src/web.rs), or
 * castle's preview of a photo it cannot show or a video it cannot play.
 */
function viewOf(b: Blob, failed: Failed): View | null {
  const mime = b.mime ?? '';
  const thumb = hasThumbnail(b.mime) ? thumbnailUrl(b.hash) : null;
  const preview: View | null =
    thumb != null && failed !== 'preview' ? {as: 'image', src: thumb, isPreview: true} : null;
  if (failed != null) return preview;
  const src = contentUrl(b.hash);
  if (mime.startsWith('image/') && mime !== 'image/svg+xml') {
    return BROWSER_IMAGES.has(mime) || preview == null ? {as: 'image', src} : preview;
  }
  if (mime.startsWith('video/')) return {as: 'video', src, poster: thumb ?? undefined};
  if (mime.startsWith('audio/')) return {as: 'audio', src};
  if (mime === 'application/pdf') return {as: 'pdf', src};
  return null;
}

export function BlobDetail({
  hash,
  onClose,
  onExport,
  onSelect,
  onFindNearby,
  onChanged,
  onDelete,
  onSignedOut,
  isCompact = false,
}: Props) {
  const [blob, setBlob] = useState<Blob | null>(null);
  const [isCorrecting, setIsCorrecting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [isLightboxOpen, setIsLightboxOpen] = useState(false);
  const [failed, setFailed] = useState<Failed>(null);

  useEffect(() => {
    const abort = new AbortController();
    setBlob(null);
    setError(null);
    setFailed(null);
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

  const view = viewOf(blob, failed);
  const src = contentUrl(blob.hash);
  const onViewError = () => setFailed(view?.isPreview === true ? 'preview' : 'content');
  const changed = (b: Blob) => {
    setBlob(b);
    onChanged?.();
  };
  const found = blob.found;
  const doc = blob.doc;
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
            {view != null && !view.isPreview && (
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

          {blob.ocr?.source === 'pdf' && (
            <Button
              label="Export searchable PDF"
              size="sm"
              onClick={() => onExport({hash: blob.hash, name: blob.name})}
            />
          )}

          {view?.as === 'image' && (
            <>
              <AspectRatio ratio={4 / 3} fit="contain">
                <img
                  src={view.src}
                  alt={blob.name}
                  onClick={() => setIsLightboxOpen(true)}
                  onError={onViewError}
                />
              </AspectRatio>
              <Lightbox
                isOpen={isLightboxOpen}
                onOpenChange={setIsLightboxOpen}
                media={{src: view.src, alt: blob.name}}
                hasZoom
              />
            </>
          )}
          {view?.as === 'video' && (
            <AspectRatio ratio={16 / 9} fit="contain">
              <video
                src={view.src}
                poster={view.poster}
                controls
                preload="metadata"
                aria-label={blob.name}
                onError={onViewError}
              />
            </AspectRatio>
          )}
          {view?.as === 'audio' && (
            <audio src={view.src} controls preload="metadata" aria-label={blob.name} />
          )}
          {view?.as === 'pdf' && (
            <AspectRatio ratio={3 / 4} fit="contain">
              <iframe src={view.src} title={blob.name} />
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
              <MetadataListItem label={takenLabel(blob.kind)}>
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
            {audioDetails(blob.audio).map(([label, value]) => (
              <MetadataListItem key={label} label={label}>{value}</MetadataListItem>
            ))}
            {doc?.title != null && <MetadataListItem label="Title">{doc.title}</MetadataListItem>}
            {doc != null && doc.authors.length > 0 && (
              <MetadataListItem label={doc.authors.length === 1 ? 'Author' : 'Authors'}>
                {doc.authors.join('; ')}
              </MetadataListItem>
            )}
            {doc?.published != null && (
              <MetadataListItem label="Published">{doc.published}</MetadataListItem>
            )}
            {doc?.created != null && (
              <MetadataListItem label="Created">{takenAt(doc.created)}</MetadataListItem>
            )}
            {doc?.modified != null && (
              <MetadataListItem label="Modified">{takenAt(doc.modified)}</MetadataListItem>
            )}
            {doc?.publisher != null && (
              <MetadataListItem label="Publisher">{doc.publisher}</MetadataListItem>
            )}
            {doc?.language != null && (
              <MetadataListItem label="Language">{doc.language}</MetadataListItem>
            )}
            {doc?.isbn != null && (
              <MetadataListItem label="ISBN">
                <Code>{doc.isbn}</Code>
              </MetadataListItem>
            )}
            {doc?.identifier != null && (
              <MetadataListItem label="Identifier">
                <Code>{doc.identifier}</Code>
              </MetadataListItem>
            )}
            {doc != null && doc.subjects.length > 0 && (
              <MetadataListItem label="Subjects">{doc.subjects.join(', ')}</MetadataListItem>
            )}
            {doc?.description != null && (
              <MetadataListItem label="Description">
                <Text type="supporting">{doc.description}</Text>
              </MetadataListItem>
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
            <MetadataListItem label="Added">{unixDate(blob.first_seen)}</MetadataListItem>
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
              ? 'Added from'
              : `Added from ${blob.sources.length} paths`}
          </Heading>
          <List density="compact" edge="flush">
            {blob.sources.map(s => {
              const [name, dir] = splitPath(s.path);
              return (
                <Item
                  key={`${s.device}:${s.path}:${s.path_hex ?? ''}`}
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

      {blob.similar.length > 0 && (
        <Section variant="transparent" padding={4} dividers={['top']}>
          <VStack gap={2}>
            <Heading level={3}>Similar photos</Heading>
            <Grid columns={{minWidth: 96}} gap={2} width="100%">
              {blob.similar.map(p => {
                const [name] = splitPath(p.sources[0]?.path ?? p.hash);
                return (
                  <ClickableCard
                    key={p.hash}
                    label={name}
                    onClick={() => onSelect?.(p.hash)}
                    isDisabled={onSelect == null}
                    padding={1}>
                    <VStack gap={1}>
                      <Preview hash={p.hash} kind="image" mime={p.mime} alt="" />
                      <Text type="supporting" color="secondary" maxLines={1} hasTabularNumbers>
                        {bytes(p.size)}
                      </Text>
                    </VStack>
                  </ClickableCard>
                );
              })}
            </Grid>
          </VStack>
        </Section>
      )}

      <OcrSection blob={blob} onSignedOut={onSignedOut} />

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

      {onDelete != null && removeAllowed() && (
        <Section variant="transparent" padding={4} dividers={['top']}>
          <Button
            label="Delete from the store"
            size="sm"
            variant="destructive"
            icon={<Icon icon={Trash2} size="sm" />}
            onClick={() => onDelete(blob)}
          />
        </Section>
      )}
    </VStack>
  );
}
