import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type RefObject,
} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Skeleton} from '@astryxdesign/core/Skeleton';
import {useImage} from './PageEditor';
import type {Paper} from './pdf';
import {
  placeAt,
  refit,
  scrollTo,
  sheetLayout,
  type Box,
  type Fit,
  type Place,
  type Sheet,
} from './sheets';

type Pages = {
  sheets: Sheet[];
  paper: Paper;
  failed: boolean; // Pages without an image are not coming.
};

// Only pages near the view hold a decoded image and its object URL.
function useNear(root: RefObject<HTMLElement | null>) {
  const target = useRef<HTMLElement>(null);
  const [near, setNear] = useState(false);
  useEffect(() => {
    const observer = new IntersectionObserver(
      (entries) => setNear(entries[entries.length - 1].isIntersecting),
      {root: root.current, rootMargin: '75%'},
    );
    observer.observe(target.current!);
    return () => observer.disconnect();
  }, [root]);
  return {target, near};
}

function PageImage({blob, style}: {blob: Blob; style: CSSProperties}) {
  const image = useImage(blob);
  return (
    <img
      ref={image}
      alt=""
      decoding="async"
      draggable={false}
      style={{position: 'absolute', maxWidth: 'none', maxHeight: 'none', ...style}}
    />
  );
}

function PageSheet({
  sheet: {image, size},
  paper,
  failed,
  label,
  root,
  style,
}: {
  sheet: Sheet;
  paper: Paper;
  failed: boolean;
  label?: string; // None inside a labelled button.
  root: RefObject<HTMLElement | null>;
  style: (aspect: number) => CSSProperties;
}) {
  const {target, near} = useNear(root);
  const {aspect, image: position} = sheetLayout(size, paper);
  const pending = !image && !failed;
  return (
    <section
      ref={target}
      role={label ? 'img' : undefined}
      aria-label={label && label + (image ? '' : failed ? ', not prepared' : ', preparing')}
      aria-hidden={!label || undefined}
      aria-busy={pending}
      style={{
        position: 'relative',
        flex: 'none',
        aspectRatio: aspect,
        overflow: 'hidden',
        // Paper is white in both themes, as in the PDF. Without its image yet,
        // a page must not look blank.
        background: image ? 'var(--color-on-dark)' : 'var(--color-skeleton)',
        boxShadow: 'var(--shadow-low)',
        ...style(aspect),
      }}>
      {near && image && <PageImage blob={image.blob} style={position} />}
      {near && pending && <Skeleton radius="none" />}
    </section>
  );
}

const MARGIN = 'var(--spacing-4)';
// Keeps the floating control off a page that fits the view.
const CONTROL = 'var(--spacing-12)';

// Widths in percent leave out a scrollbar that takes space. 100cqw doesn't.
const fitted = {
  page: (aspect: number) => ({
    width: `min(100%, max(100cqh - ${MARGIN} - ${CONTROL}, 6rem) * ${aspect})`,
  }),
  width: () => ({width: '100%'}),
};

export function ScanPreview({
  sheets,
  paper,
  failed,
  fit,
  onFit,
  start = 0,
}: Pages & {
  fit: Fit;
  onFit: (fit: Fit) => void;
  start?: number; // The page to open at.
}) {
  const view = useRef<HTMLElement>(null);
  const column = useRef<HTMLElement>(null);
  const place = useRef<Place>({page: start, offset: 0});

  function measure() {
    const pages = Array.from(column.current!.children) as HTMLElement[];
    return {
      box: view.current!,
      boxes: pages.map((page) => ({top: page.offsetTop, height: page.offsetHeight})),
      margin: parseFloat(getComputedStyle(column.current!).paddingTop),
    };
  }

  // Another fit, window size, paper or page shape keeps the same page in view.
  const measured = useRef<Box[]>([]);
  const restored = useRef<number | null>(null);
  useLayoutEffect(() => {
    function restore(isRefit = false) {
      const {box, boxes, margin} = measure();
      if (!box.clientHeight) return;
      if (isRefit && measured.current.length)
        place.current = refit(place.current, measured.current, boxes);
      measured.current = boxes;
      box.scrollTop = scrollTo(boxes, place.current, margin);
      restored.current = box.scrollTop;
    }
    restore(true);
    const observer = new ResizeObserver(() => restore());
    observer.observe(view.current!);
    observer.observe(column.current!);
    return () => observer.disconnect();
  }, [fit]);

  return (
    <section
      style={{
        position: 'relative',
        display: 'grid',
        gridTemplateColumns: 'minmax(0, 1fr)',
        gridTemplateRows: 'minmax(0, 1fr)',
        background: 'var(--color-background-body)',
      }}>
      <section
        ref={view}
        aria-label="PDF preview"
        tabIndex={0}
        onScroll={() => {
          const {box, boxes, margin} = measure();
          // Our own scrolling keeps the page chosen, even if the end of the
          // pages stops it short of the top.
          if (!box.clientHeight || box.scrollTop === restored.current) return;
          restored.current = null;
          place.current = placeAt(boxes, box.scrollTop, box.clientHeight, margin);
        }}
        style={{
          position: 'relative',
          overflow: 'hidden auto',
          overflowAnchor: 'none',
          overscrollBehavior: 'contain',
          containerType: 'size',
          outlineOffset: 'calc(-1 * var(--spacing-1))',
        }}>
        <section
          ref={column}
          style={{
            display: 'grid',
            boxSizing: 'border-box',
            minHeight: '100%',
            alignContent: 'center',
            justifyItems: 'center',
            gap: MARGIN,
            padding: MARGIN,
            paddingBottom: CONTROL,
          }}>
          {sheets.map((sheet, i) => (
            <PageSheet
              key={i}
              sheet={sheet}
              paper={paper}
              failed={failed}
              label={`Page ${i + 1} of ${sheets.length}`}
              root={view}
              style={fitted[fit]}
            />
          ))}
        </section>
      </section>
      <section
        style={{
          position: 'absolute',
          bottom: 'var(--spacing-2)',
          left: '50%',
          transform: 'translateX(-50%)',
          background: 'var(--color-background-popover)',
          borderRadius: 'var(--radius-element)',
          boxShadow: 'var(--shadow-med)',
        }}>
        <SegmentedControl
          label="Preview size"
          size="sm"
          value={fit}
          onChange={(value) => onFit(value as Fit)}>
          <SegmentedControlItem value="page" label="Fit page" />
          <SegmentedControlItem value="width" label="Fit width" />
        </SegmentedControl>
      </section>
    </section>
  );
}

export function PageThumbnails({
  sheets,
  paper,
  failed,
  onOpen,
}: Pages & {onOpen: (page: number) => void}) {
  const row = useRef<HTMLElement>(null);
  return (
    <section
      ref={row}
      aria-label="PDF pages"
      style={{
        display: 'flex',
        overflowX: 'auto',
        overscrollBehaviorX: 'contain',
        background: 'var(--color-background-body)',
        borderRadius: 'var(--radius-element)',
      }}>
      {sheets.map((sheet, i) => (
        <Button
          key={i}
          label={`Open page ${i + 1} of ${sheets.length}`}
          variant="ghost"
          onClick={(event) => {
            // Safari doesn't focus a button on a tap. Closing returns here.
            event.currentTarget.focus({preventScroll: true});
            onOpen(i);
          }}
          style={{height: 'auto', flex: 'none', padding: 'var(--spacing-2)'}}>
          <PageSheet
            sheet={sheet}
            paper={paper}
            failed={failed}
            root={row}
            style={() => ({height: 'clamp(4rem, 14dvh, 7rem)'})}
          />
        </Button>
      ))}
    </section>
  );
}
