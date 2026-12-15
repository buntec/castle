import {useState} from 'react';
import {AspectRatio} from '@astryxdesign/core/AspectRatio';
import {Center} from '@astryxdesign/core/Center';
import {hasThumbnail, thumbnailUrl} from '../api';
import type {Kind} from '../api';
import {KindIcon} from './KindIcon';

type Props = {
  hash: string;
  kind: Kind;
  mime: string | null;
  /** Empty when a name beside the preview already says what it shows. */
  alt: string;
  /** Show the full frame when comparing crops. */
  fit?: 'cover' | 'contain';
};

/**
 * A square preview filling its container's width: the photo or a frame of
 * the video, loaded only when it scrolls into view (each one is decoded on
 * the server), or the kind's icon for anything castle makes no preview of.
 */
export function Preview({hash, kind, mime, alt, fit = 'cover'}: Props) {
  const [failedHash, setFailedHash] = useState<string | null>(null);
  const showPhoto = hasThumbnail(mime) && failedHash !== hash;
  return (
    <AspectRatio ratio={1} fit={showPhoto ? fit : 'center'}>
      {showPhoto ? (
        <img
          src={thumbnailUrl(hash)}
          alt={alt}
          loading="lazy"
          decoding="async"
          onError={() => setFailedHash(hash)}
        />
      ) : (
        <Center>
          <KindIcon kind={kind} size="lg" />
        </Center>
      )}
    </AspectRatio>
  );
}
