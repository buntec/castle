import {useEffect, useState} from 'react';
import type {ReactNode} from 'react';
import {BottomSheet} from '@astryxdesign/core/BottomSheet';
import {useMediaQuery} from '@astryxdesign/core/hooks';
import {Layout, LayoutPanel} from '@astryxdesign/core/Layout';
import {ResizeHandle, useResizable} from '@astryxdesign/core/Resizable';
import {useOcr} from '../ocr';
import {BlobDetail} from './BlobDetail';

// A phone has no width to spare for a side panel; it gets a sheet instead.
const COMPACT_QUERY =
  '(max-width: 768px), (max-width: 1024px) and (pointer: coarse) and (hover: none)';

type Props = {
  header: ReactNode;
  content: ReactNode;
  /** The blob whose details are open. */
  selected: string | null;
  /** Changes when files changed elsewhere, such as many at once: details load again. */
  revision?: number;
  onSelect: (hash: string | null) => void;
  onFindNearby?: (latlon: string) => void;
  /** The selected blob's tags or corrections changed. */
  onChanged?: () => void;
  /** The selected blob was removed from the store (its details close). */
  onRemoved?: (hashes: string[]) => void;
  onSignedOut: () => void;
};

/**
 * A page with a list of blobs and, for the selected one, a resizable details
 * panel beside it (a bottom sheet on small screens).
 */
export function DetailFrame({
  header,
  content,
  selected,
  revision = 0,
  onSelect,
  onFindNearby,
  onChanged,
  onRemoved,
  onSignedOut,
}: Props) {
  const isCompact = useMediaQuery(COMPACT_QUERY);
  // The open file's OCR finished: its details load again, with its text.
  const ocr = useOcr();
  const [ocrDone, setOcrDone] = useState(0);
  useEffect(
    () =>
      ocr?.onFinished(hashes => {
        if (selected != null && hashes.includes(selected)) setOcrDone(n => n + 1);
      }),
    [ocr, selected],
  );
  const width = useResizable({
    defaultSize: 440,
    minSize: 320,
    maxSize: 900,
    autoSaveId: 'castle-detail-width',
  });

  const detail = (compact: boolean) =>
    selected == null ? null : (
      // Keyed by the file: replies to edits of another file never land here.
      <BlobDetail
        key={`${selected}:${revision}:${ocrDone}`}
        hash={selected}
        onClose={() => onSelect(null)}
        onSelect={onSelect}
        onFindNearby={onFindNearby}
        onChanged={onChanged}
        onRemoved={hashes => {
          onSelect(null);
          onRemoved?.(hashes);
        }}
        onSignedOut={onSignedOut}
        isCompact={compact}
      />
    );

  const panel =
    selected == null || isCompact ? undefined : (
      <>
        <ResizeHandle
          resizable={width.props}
          isReversed
          isAlwaysVisible={false}
          label="Resize details"
        />
        <LayoutPanel resizable={width.props} hasDivider padding={0} label="Details">
          {detail(false)}
        </LayoutPanel>
      </>
    );

  return (
    <>
      <Layout height="fill" padding={0} header={header} content={content} end={panel} />
      <BottomSheet
        isOpen={isCompact && selected != null}
        onOpenChange={open => !open && onSelect(null)}
        label="Details"
        height="tall"
        padding={0}>
        {detail(true)}
      </BottomSheet>
    </>
  );
}
