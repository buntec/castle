import {useEffect, useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import type {Page} from './pages';

type Drag = {id: string; start: number; x: number; to: number; pointer: number};

export function PageStrip({
  pages,
  selected,
  onSelect,
  onMove,
}: {
  pages: Page[];
  selected: Page | undefined;
  onSelect: (id: string) => void;
  onMove: (id: string, to: number) => void;
}) {
  const strip = useRef<HTMLElement>(null);
  const selectedIndex = selected ? pages.indexOf(selected) : -1;
  useEffect(() => {
    const row = strip.current!;
    const target = selectedIndex < 0 ? row.lastElementChild : row.children[selectedIndex];
    if (!target) return;
    const observer = new ResizeObserver(() => {
      if (selectedIndex < 0) row.scrollLeft = row.scrollWidth;
      else target.scrollIntoView({block: 'nearest', inline: 'nearest'});
    });
    observer.observe(target);
    observer.observe(row);
    return () => observer.disconnect();
  }, [pages.length, selectedIndex]);

  const drag = useRef<Drag | null>(null);
  const [destination, setDestination] = useState<number | null>(null);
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
    const row = strip.current!;
    const x = d.x - row.getBoundingClientRect().left + row.scrollLeft;
    // Uniform slots keep hit testing stable as the strip scrolls.
    const stride =
      row.children[1].getBoundingClientRect().left - row.children[0].getBoundingClientRect().left;
    d.to = Math.max(0, Math.min(row.children.length - 1, Math.floor(x / stride)));
    setDestination(d.to);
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

  return (
    <section
      ref={strip}
      aria-label="Scanned pages"
      style={{display: 'flex', overflowX: 'auto', gap: 'var(--spacing-2)'}}>
      {pages.map((page, i) => (
        <Button
          key={page.id}
          label={`Edit page ${i + 1}`}
          aria-label={`Edit page ${i + 1}`}
          aria-current={page === selected ? 'page' : undefined}
          aria-description="Alt and Left or Right arrow moves this page."
          variant={page === selected ? 'primary' : 'ghost'}
          onClick={(event) => {
            if (!event.detail || !skipClick.current) onSelect(page.id);
          }}
          onKeyDown={(event) => {
            if (!event.altKey || !['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
            event.preventDefault();
            onMove(page.id, i + (event.key === 'ArrowLeft' ? -1 : 1));
          }}
          onPointerDown={(event) => {
            if (!event.isPrimary || event.button !== 0) return;
            skipClick.current = false;
            if (pages.length < 2 || (event.pointerType !== 'mouse' && page !== selected)) return;
            const {clientX: x, pointerId: pointer} = event;
            drag.current = {id: page.id, start: x, x, to: i, pointer};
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
            if (skipClick.current) onMove(d.id, d.to);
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
            outline: destination === i ? 'solid var(--color-accent)' : undefined,
            outlineOffset: 'calc(-1 * var(--spacing-1))',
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
      ))}
    </section>
  );
}
