import {useState} from 'react';
import {AspectRatio} from '@astryxdesign/core/AspectRatio';
import {Center} from '@astryxdesign/core/Center';
import {ClickableCard} from '@astryxdesign/core/ClickableCard';
import {Grid} from '@astryxdesign/core/Grid';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {hasThumbnail, thumbnailUrl} from '../api';
import type {Hit} from '../api';
import {splitPath, takenAt} from '../format';
import {KindIcon} from './KindIcon';

type Props = {
  hits: Hit[];
  onSelect: (hash: string) => void;
};

/** Search results as tiles: a preview where castle can make one, else the kind's icon. */
export function PhotoGrid({hits, onSelect}: Props) {
  return (
    <Grid columns={{minWidth: 160}} gap={3} width="100%">
      {hits.map(hit => (
        <Tile key={hit.hash} hit={hit} onSelect={onSelect} />
      ))}
    </Grid>
  );
}

function Tile({hit, onSelect}: {hit: Hit; onSelect: (hash: string) => void}) {
  const [hasFailed, setHasFailed] = useState(false);
  const [name] = splitPath(hit.paths[0] ?? hit.hash);
  const showPreview = hasThumbnail(hit.mime) && !hasFailed;
  return (
    <ClickableCard label={name} onClick={() => onSelect(hit.hash)} padding={2}>
      <VStack gap={2}>
        <AspectRatio ratio={1} fit={showPreview ? 'cover' : 'center'}>
          {showPreview ? (
            <img
              src={thumbnailUrl(hit.hash)}
              alt={name}
              loading="lazy"
              decoding="async"
              onError={() => setHasFailed(true)}
            />
          ) : (
            <Center>
              <KindIcon kind={hit.kind} size="lg" />
            </Center>
          )}
        </AspectRatio>
        <VStack gap={0}>
          <Text maxLines={1} weight="medium">
            {name}
          </Text>
          <Text type="supporting" color="secondary" maxLines={1} hasTabularNumbers>
            {hit.taken_at != null ? takenAt(hit.taken_at) : (hit.mime ?? hit.kind)}
          </Text>
        </VStack>
      </VStack>
    </ClickableCard>
  );
}
