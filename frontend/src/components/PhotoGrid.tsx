import {ClickableCard} from '@astryxdesign/core/ClickableCard';
import {Grid} from '@astryxdesign/core/Grid';
import {VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {Hit} from '../api';
import {splitPath, takenAt} from '../format';
import {Preview} from './Preview';

type Props = {
  hits: Hit[];
  onSelect: (hash: string) => void;
};

/** Search results as tiles: a preview where castle can make one, else the kind's icon. */
export function PhotoGrid({hits, onSelect}: Props) {
  return (
    <Grid columns={{minWidth: 160}} gap={3} width="100%">
      {hits.map(hit => {
        const [name] = splitPath(hit.paths[0] ?? hit.hash);
        return (
          <ClickableCard
            key={hit.hash}
            label={name}
            onClick={() => onSelect(hit.hash)}
            padding={2}>
            <VStack gap={2}>
              {/* The card's label and caption name the file already. */}
              <Preview hash={hit.hash} kind={hit.kind} mime={hit.mime} alt="" />
              <VStack gap={0}>
                <Text maxLines={1} weight="medium">
                  {name}
                </Text>
                <Text type="supporting" color="secondary" maxLines={1} hasTabularNumbers>
                  {hit.taken_at != null ? takenAt(hit.taken_at) : (hit.mime ?? 'Unknown type')}
                </Text>
              </VStack>
            </VStack>
          </ClickableCard>
        );
      })}
    </Grid>
  );
}
