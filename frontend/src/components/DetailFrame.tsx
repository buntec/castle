import {useEffect, useState} from 'react';
import type {ReactNode} from 'react';
import {BottomSheet} from '@astryxdesign/core/BottomSheet';
import {Dialog} from '@astryxdesign/core/Dialog';
import {useMediaQuery} from '@astryxdesign/core/hooks';
import {Layout, LayoutPanel} from '@astryxdesign/core/Layout';
import {ResizeHandle, useResizable} from '@astryxdesign/core/Resizable';
import type {Blob} from '../api';
import {useOcr} from '../ocr';
import {goneHashes} from '../remove';
import {BlobDetail} from './BlobDetail';
import {SearchablePdf} from './Ocr';
import {RemoveForm} from './Remove';

// A phone has no width to spare for a side panel; it gets a sheet instead.
export const COMPACT_QUERY =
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
  /**
   * Files were removed from the store (the selected one's details close),
   * or may have been, when a removal failed (none named): search again.
   */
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
  const compactViewport = useMediaQuery(COMPACT_QUERY);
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
  // Keep the export alive across OCR refreshes. Defer layout switches
  // until it closes so a newly opened bottom sheet cannot cover the dialog.
  const [scan, setScan] = useState<(Pick<Blob, 'hash' | 'name'> & {compact: boolean}) | null>(null);
  const isCompact = scan?.compact ?? compactViewport;
  // The file being deleted. Its dialog is here, not in the details: those
  // load again (when its OCR finishes, say) without closing it.
  const [deleting, setDeleting] = useState<Blob | null>(null);
  const [isDeleting, setIsDeleting] = useState(false);
  // A removal failed in a way that may have removed the open file: its
  // details load again, and say so if it is gone.
  const [maybeRemoved, setMaybeRemoved] = useState(0);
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
        key={`${selected}:${revision}:${ocrDone}:${maybeRemoved}`}
        hash={selected}
        onClose={() => onSelect(null)}
        onExport={blob => setScan({...blob, compact})}
        onSelect={onSelect}
        onFindNearby={onFindNearby}
        onChanged={onChanged}
        onDelete={onRemoved == null ? undefined : setDeleting}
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
      <Dialog
        isOpen={scan != null}
        onOpenChange={open => !open && setScan(null)}
        width={480}
        purpose="form">
        {scan != null && (
          <SearchablePdf blob={scan} onClose={() => setScan(null)} onSignedOut={onSignedOut} />
        )}
      </Dialog>
      <Dialog
        isOpen={deleting != null}
        // Stays open while it deletes: its reply belongs to it.
        onOpenChange={open => !open && !isDeleting && setDeleting(null)}
        width={480}
        purpose="form">
        {deleting != null && (
          <RemoveForm
            files={[
              {hash: deleting.hash, size: deleting.size, paths: deleting.sources.map(s => s.path)},
            ]}
            blob={deleting}
            isSaving={isDeleting}
            onSavingChange={setIsDeleting}
            onClose={() => setDeleting(null)}
            onDone={reply => {
              const gone = goneHashes(reply);
              if (gone.includes(deleting.hash)) onSelect(null);
              onRemoved?.(gone);
              // Stays open to show what went wrong.
              if (reply.warning == null && reply.errors.length === 0) setDeleting(null);
            }}
            onMaybeChanged={() => {
              setMaybeRemoved(n => n + 1);
              onRemoved?.([]);
            }}
            onSignedOut={onSignedOut}
          />
        )}
      </Dialog>
    </>
  );
}
