import type {ReactNode} from 'react';
import {CheckboxInput} from '@astryxdesign/core/CheckboxInput';
import {ClickableCard} from '@astryxdesign/core/ClickableCard';
import {Grid} from '@astryxdesign/core/Grid';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import type {Hit} from '../api';
import {splitPath, takenAt} from '../format';
import {Preview} from './Preview';

type Props = {
  hits: Hit[];
  onSelect: (hash: string) => void;
  /** The files picked for a change to many at once. */
  picked: ReadonlySet<string>;
  /** A tile's checkbox, or a click with Shift, Ctrl or ⌘, toggled it. */
  onPick: (hit: Hit, isPicked: boolean) => void;
};

/** Search results as tiles: a preview where castle can make one, else the kind's icon. */
export function PhotoGrid({hits, onSelect, picked, onPick}: Props) {
  return (
    <Grid columns={{minWidth: 160}} gap={3} width="100%">
      {hits.map(hit => {
        const [name] = splitPath(hit.paths[0] ?? hit.hash);
        const isPicked = picked.has(hit.hash);
        return (
          <PickCard
            key={hit.hash}
            label={name}
            isPicked={isPicked}
            onToggle={() => onPick(hit, !isPicked)}
            onOpen={() => onSelect(hit.hash)}>
            <VStack gap={2}>
              {/* The card's label and caption name the file already. */}
              <Preview hash={hit.hash} kind={hit.kind} mime={hit.mime} alt="" />
              <HStack gap={2} vAlign="start">
                <CheckboxInput
                  label={`Select ${name}`}
                  isLabelHidden
                  size="sm"
                  value={isPicked}
                  onChange={v => onPick(hit, v)}
                />
                <StackItem size="fill">
                  <VStack gap={0}>
                    <Text maxLines={1} weight="medium">
                      {name}
                    </Text>
                    <Text type="supporting" color="secondary" maxLines={1} hasTabularNumbers>
                      {hit.taken_at != null ? takenAt(hit.taken_at) : (hit.mime ?? 'Unknown type')}
                    </Text>
                  </VStack>
                </StackItem>
              </HStack>
            </VStack>
          </PickCard>
        );
      })}
    </Grid>
  );
}

export function PickCard({label, isPicked, onToggle, onOpen, children}: {
  label: string;
  isPicked: boolean;
  onToggle: () => void;
  onOpen: () => void;
  children: ReactNode;
}) {
  return (
    <ClickableCard
      label={label}
      variant={isPicked ? 'blue' : 'default'}
      // Shift-click picks a range; it must not select text too, or the
      // card ignores clicks while the selection lasts.
      onMouseDown={e => {
        if (e.shiftKey) e.preventDefault();
      }}
      onClick={e => {
        if (e.shiftKey || e.metaKey || e.ctrlKey) onToggle();
        else onOpen();
      }}
      padding={2}>
      {children}
    </ClickableCard>
  );
}
