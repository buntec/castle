import {useEffect, useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {Text} from '@astryxdesign/core/Text';
import {Merge, Scissors} from 'lucide-react';
import {documents, dropPlace, type ScanPage} from './review';

type Place = {over: number; after: boolean};
type Drag = Place & {id: string; start: number; x: number; pointer: number};

export function PageStrip({
  pages,
  saved,
  next,
  selected,
  onSelect,
  onStep,
  onDrop,
  onToggleBoundary,
}: {
  pages: ScanPage[];
  saved: number; // Documents of this scan already saved, for numbering.
  next?: string; // What the next capture starts, shown after the last page.
  selected: ScanPage | undefined;
  onSelect: (id: string) => void;
  onStep: (id: string, step: -1 | 1) => void;
  onDrop: (id: string, to: number, document: string) => void;
  onToggleBoundary: (id: string) => void;
}) {
  const strip = useRef<HTMLElement>(null);
  const selectedIndex = selected ? pages.indexOf(selected) : -1;
  // Splitting or merging resizes the groups. Keep the control just used in
  // view, not the selected page, until the pages change some other way.
  const boundary = useRef<HTMLElement | null>(null);
  const toggled = useRef(false);
  useLayoutEffect(() => {
    if (toggled.current) boundary.current?.scrollIntoView({block: 'nearest', inline: 'nearest'});
    else boundary.current = null;
    toggled.current = false;
  }, [pages]);

  useEffect(() => {
    const row = strip.current!;
    const target = selectedIndex < 0 ? row.lastElementChild : row.children[selectedIndex];
    boundary.current = null;
    if (!target) return;
    const observer = new ResizeObserver(() => {
      if (selectedIndex < 0) row.scrollLeft = row.scrollWidth;
      else (boundary.current ?? target).scrollIntoView({block: 'nearest', inline: 'nearest'});
    });
    observer.observe(target);
    observer.observe(row);
    return () => observer.disconnect();
  }, [pages.length, selectedIndex, next]);

  const drag = useRef<Drag | null>(null);
  const [destination, setDestination] = useState<(Place & {id: string}) | null>(null);
  const skipClick = useRef(false);
  const dragging = destination !== null;

  // Undo, keyboard reordering or another capture can change the slots
  // under a held pointer. Cancel before the next move or scroll frame.
  useLayoutEffect(() => {
    if (!drag.current) return;
    skipClick.current = true;
    drag.current = null;
    setDestination(null);
  }, [pages]);

  function aim(d: Drag) {
    // Split the space between two thumbnails, with its controls, down the middle.
    const slots = pages.map((_, i) =>
      strip.current!.children[i].lastElementChild!.getBoundingClientRect(),
    );
    const next = slots.findIndex(
      ({right}, i) => i === slots.length - 1 || d.x < (right + slots[i + 1].left) / 2,
    );
    const {left, right} = slots[next];
    d.over = next;
    d.after = d.x > (left + right) / 2;
    setDestination({id: d.id, over: d.over, after: d.after});
  }

  useEffect(() => {
    if (!dragging) return;
    const row = strip.current!;
    let frame: number;
    function scroll() {
      const d = drag.current;
      if (!d) return;
      const {left, right} = row.getBoundingClientRect();
      const edge = Math.min(40, row.clientWidth / 5);
      const direction = Number(d.x > right - edge) - Number(d.x < left + edge);
      if (direction) {
        row.scrollLeft += direction * 8;
        aim(d);
      }
      frame = requestAnimationFrame(scroll);
    }
    frame = requestAnimationFrame(scroll);
    return () => cancelAnimationFrame(frame);
  }, [dragging]);

  const groups = documents(pages);
  const grouped = groups.length + saved > 1;
  const document = destination && pages.find((page) => page.id === destination.id)?.document;
  // Dropping within a document takes a slot, elsewhere one side of a page.
  function marker(page: ScanPage, i: number) {
    if (destination?.over !== i) return;
    if (page.document === document)
      return {
        outline: 'solid var(--color-accent)',
        outlineOffset: 'calc(-1 * var(--spacing-1))',
      };
    const side = destination.after ? '-1 * var(--spacing-1)' : 'var(--spacing-1)';
    return {boxShadow: `inset calc(${side}) 0 var(--color-accent)`};
  }

  return (
    <section
      ref={strip}
      aria-label="Scanned pages"
      style={{display: 'flex', overflowX: 'auto', gap: grouped ? undefined : 'var(--spacing-2)'}}>
      {groups.flatMap((group, g) =>
        group.pages.map((page, n) => {
          const i = pages.indexOf(page);
          const first = n === 0;
          const last = n === group.pages.length - 1;
          const number = saved + g + 1;
          return (
            // One flat child per page keeps focus and a held pointer when a
            // page changes documents.
            <section
              key={page.id}
              style={{
                flex: 'none',
                display: 'flex',
                alignItems: 'center',
                gap: 'var(--spacing-1)',
                ...(grouped && {
                  background: 'var(--color-background-muted)',
                  marginInlineStart: first && i > 0 ? 'var(--spacing-2)' : undefined,
                  borderStartStartRadius: first ? 'var(--radius-element)' : undefined,
                  borderEndStartRadius: first ? 'var(--radius-element)' : undefined,
                  borderStartEndRadius: last ? 'var(--radius-element)' : undefined,
                  borderEndEndRadius: last ? 'var(--radius-element)' : undefined,
                }),
              }}>
              {selected && i > 0 && (
                <Button
                  label={
                    first
                      ? `Merge document ${number} into ${number - 1}`
                      : `Split before page ${i + 1}`
                  }
                  tooltip={first ? 'Merge documents' : 'Split here'}
                  isIconOnly
                  size="sm"
                  variant="ghost"
                  icon={<Icon icon={first ? Merge : Scissors} />}
                  onClick={(event) => {
                    boundary.current = event.currentTarget;
                    toggled.current = true;
                    onToggleBoundary(page.id);
                  }}
                  style={{
                    flex: 'none',
                    alignSelf: 'stretch',
                    width: 'var(--spacing-7)',
                    height: 'auto',
                    aspectRatio: 'auto',
                  }}
                />
              )}
              {grouped && first && (
                <Text
                  type="supporting"
                  style={{paddingInline: 'var(--spacing-1)', whiteSpace: 'nowrap'}}>
                  Doc {number}
                </Text>
              )}
              <Button
                label={
                  `Edit page ${i + 1}` +
                  (grouped ? `, document ${number} page ${n + 1} of ${group.pages.length}` : '')
                }
                aria-current={page === selected ? 'page' : undefined}
                aria-description="Alt and Left or Right arrow moves this page."
                variant={page === selected ? 'primary' : 'ghost'}
                onClick={(event) => {
                  if (!event.detail || !skipClick.current) onSelect(page.id);
                }}
                onKeyDown={(event) => {
                  if (!event.altKey || !['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
                  event.preventDefault();
                  onStep(page.id, event.key === 'ArrowLeft' ? -1 : 1);
                }}
                onPointerDown={(event) => {
                  if (!event.isPrimary || event.button !== 0) return;
                  skipClick.current = false;
                  if (pages.length < 2 || (event.pointerType !== 'mouse' && page !== selected))
                    return;
                  const {clientX: x, pointerId: pointer} = event;
                  drag.current = {id: page.id, start: x, x, over: i, after: false, pointer};
                  event.currentTarget.setPointerCapture(pointer);
                }}
                onPointerMove={(event) => {
                  const d = drag.current;
                  if (!d || d.pointer !== event.pointerId) return;
                  d.x = event.clientX;
                  if (Math.abs(d.x - d.start) < 5 && !skipClick.current) return;
                  skipClick.current = true;
                  aim(d);
                }}
                onPointerUp={(event) => {
                  const d = drag.current;
                  if (!d || d.pointer !== event.pointerId) return;
                  drag.current = null;
                  setDestination(null);
                  if (!skipClick.current) return;
                  const {to, document} = dropPlace(pages, d.id, d.over, d.after);
                  onDrop(d.id, to, document);
                }}
                onLostPointerCapture={(event) => {
                  if (drag.current?.pointer === event.pointerId) {
                    drag.current = null;
                    setDestination(null);
                  }
                }}
                style={{
                  height: 'auto',
                  padding: 'var(--spacing-1)',
                  flex: 'none',
                  touchAction: page === selected ? 'none' : 'pan-x',
                  cursor: dragging ? 'grabbing' : 'grab',
                  ...marker(page, i),
                }}>
                <img
                  src={page.thumbnail}
                  draggable={false}
                  alt={`Page ${i + 1}`}
                  style={{
                    height: 'clamp(2.5rem, 9dvh, 5rem)',
                    width: '5rem',
                    objectFit: 'contain',
                    pointerEvents: 'none',
                  }}
                />
              </Button>
            </section>
          );
        }),
      )}
      {next && (
        <section
          aria-hidden
          style={{
            flex: 'none',
            display: 'grid',
            alignContent: 'center',
            width: '6rem',
            padding: 'var(--spacing-1)',
            textAlign: 'center',
            marginInlineStart: grouped ? 'var(--spacing-2)' : undefined,
            border: 'thin dashed var(--color-accent)',
            borderRadius: 'var(--radius-element)',
          }}>
          <Text type="supporting">{next}</Text>
        </section>
      )}
    </section>
  );
}
