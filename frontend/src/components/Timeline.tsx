import {useEffect, useMemo, useRef, useState} from 'react';
import type {KeyboardEvent, PointerEvent as ReactPointerEvent} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, StackItem, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {useTheme} from '@astryxdesign/core/theme';
import {ZoomOut} from 'lucide-react';
import {ApiError, SignedOut, timeline} from '../api';
import type {Filters, TimelineReply} from '../api';
import {count} from '../format';
import {nextPeriod, periodName, periodsToShow, tickLabel, unitFor, widerRange} from '../period';

/** Typing pauses this long before the timeline loads: as the search. */
const DEBOUNCE_MS = 250;
/** Heights of the bars' area and of the axis labels below it, in CSS pixels. */
const PLOT_HEIGHT = 72;
const AXIS_HEIGHT = 18;
/** Space between bars, and the rounding of their tops. */
const GAP = 2;
const RADIUS = 4;
/** A label's width per character, about, at the axis font size. */
const CHAR_WIDTH = 7;
/** Space kept between axis labels. */
const LABEL_GAP = 12;

type Props = {
  filters: Filters;
  /** Count only files with a location, as the map shows. */
  located: boolean;
  /** Narrow the search to [after, before), or widen it ('' for no bound). */
  onRangeChange: (after: string, before: string) => void;
  onSignedOut: () => void;
  /** Bumped when files changed or a search is retried: load the counts again. */
  revision: number;
};

/** A range of bars, by index, in either order. */
type Span = {from: number; to: number};

/**
 * How all files the search finds spread over time, as bars per year, month
 * or day: the finer, the narrower the range searched. Clicking a bar, or
 * dragging across several, searches that period.
 */
export function Timeline({filters, located, onRangeChange, onSignedOut, revision}: Props) {
  const unit = unitFor(filters.after, filters.before);
  // The latest reply and the range it was asked for: drawn until the next
  // one comes, so the chart does not blink while a click drills down.
  const [shown, setShown] = useState<{reply: TimelineReply; after: string; before: string} | null>(
    null,
  );
  const [error, setError] = useState<ApiError | null>(null);
  // Bumped by the timeline's own Retry: it can fail while the search does not.
  const [retry, setRetry] = useState(0);
  const svgRef = useRef<SVGSVGElement | null>(null);
  const [width, setWidth] = useState(0);
  // The bar hovered and the one with the keyboard focus.
  const [hover, setHover] = useState<number | null>(null);
  const [focus, setFocus] = useState(0);
  const [hasFocus, setHasFocus] = useState(false);
  // Bars being picked: dragged across, or Shift and arrow keys.
  const [span, setSpan] = useState<Span | null>(null);
  // The pointer dragging across bars, and the bar it started on.
  const dragging = useRef<{pointerId: number; from: number} | null>(null);
  const {token} = useTheme();

  useEffect(() => {
    const abort = new AbortController();
    const timer = window.setTimeout(() => {
      timeline(filters, unit, abort.signal, located)
        .then(r => {
          // New bars: the focus, a hover and a half-made pick are not theirs.
          dragging.current = null;
          setSpan(null);
          setHover(null);
          setFocus(0);
          setShown({reply: r, after: filters.after, before: filters.before});
          setError(null);
        })
        .catch((e: unknown) => {
          if (abort.signal.aborted) return;
          if (e instanceof SignedOut) onSignedOut();
          // The search above says why it failed, such as a bad query.
          else setError(e instanceof ApiError ? e : new ApiError(0, String(e)));
        });
    }, DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      abort.abort();
    };
  }, [filters, unit, located, onSignedOut, revision, retry]);

  const bars = useMemo(() => {
    if (shown == null) return [];
    const {reply, after, before} = shown;
    const counts = new Map(reply.buckets.map(b => [b.period, b.count]));
    return periodsToShow(
      reply.buckets.map(b => b.period),
      reply.unit,
      after,
      before,
    ).map(period => ({period, count: counts.get(period) ?? 0}));
  }, [shown]);

  // The bars of an earlier search are not shown next to this one's error.
  const isDrawn = error == null && bars.length > 0;
  useEffect(() => {
    const svg = svgRef.current;
    if (svg == null) return;
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    observer.observe(svg);
    return () => observer.disconnect();
  }, [isDrawn]);

  const wider = widerRange(filters.after, filters.before);
  // A first load that failed says so too.
  if (shown == null && error == null) return null;
  const undated = shown?.reply.undated ?? 0;
  const imprecise = shown?.reply.imprecise ?? 0;
  const shownUnit = shown?.reply.unit ?? unit;
  if (error == null && bars.length === 0 && undated === 0 && imprecise === 0 && wider == null) {
    return null;
  }
  const max = Math.max(1, ...bars.map(b => b.count));
  const slot = bars.length > 0 ? width / bars.length : 0;
  const barWidth = Math.max(1, slot - GAP);
  const longest = Math.max(0, ...bars.map(b => tickLabel(b.period, null).length));
  const labelEvery = Math.max(1, Math.ceil((longest * CHAR_WIDTH + LABEL_GAP) / Math.max(slot, 1)));
  // Every labelEvery-th bar is labeled, if its label fits; each says the
  // month or year when it differs from the label before it.
  const ticks = new Map<number, string>();
  let previous: string | null = null;
  for (let i = 0; i < bars.length; i += labelEvery) {
    const label = tickLabel(bars[i].period, previous);
    if (i * slot + label.length * CHAR_WIDTH > width) break;
    ticks.set(i, label);
    previous = bars[i].period;
  }
  const color = {
    bar: token('--color-data-categorical-blue'),
    // Bars outside a pick being made.
    muted: token('--color-data-neutral'),
    axis: token('--color-border-emphasized'),
    label: token('--color-text-secondary'),
    focus: token('--color-text-primary'),
  };

  const inSpan = (i: number) =>
    span == null || (i >= Math.min(span.from, span.to) && i <= Math.max(span.from, span.to));
  const search = (s: Span) => {
    const lo = bars[Math.min(s.from, s.to)];
    const hi = bars[Math.max(s.from, s.to)];
    if (lo == null || hi == null) return;
    setSpan(null);
    // After 9999 there is no period to end with: no upper bound.
    onRangeChange(lo.period, nextPeriod(hi.period) ?? '');
  };
  const barAt = (clientX: number) => {
    const svg = svgRef.current;
    // Not laid out yet: no bar is anywhere.
    if (svg == null || bars.length === 0 || slot <= 0) return null;
    const x = clientX - svg.getBoundingClientRect().left;
    return Math.min(bars.length - 1, Math.max(0, Math.floor(x / slot)));
  };

  const onPointerDown = (e: ReactPointerEvent<SVGSVGElement>) => {
    // One pointer drags; others are ignored meanwhile.
    if (e.button !== 0 || dragging.current != null) return;
    const i = barAt(e.clientX);
    if (i == null) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    dragging.current = {pointerId: e.pointerId, from: i};
    setSpan({from: i, to: i});
    setFocus(i);
  };
  const onPointerMove = (e: ReactPointerEvent<SVGSVGElement>) => {
    const i = barAt(e.clientX);
    setHover(i);
    const drag = dragging.current;
    if (drag?.pointerId === e.pointerId && i != null) setSpan({from: drag.from, to: i});
  };
  const onPointerUp = (e: ReactPointerEvent<SVGSVGElement>) => {
    const drag = dragging.current;
    if (drag?.pointerId !== e.pointerId) return;
    dragging.current = null;
    const to = barAt(e.clientX);
    if (to != null) search({from: drag.from, to});
  };

  /** Let go of a drag or a pick, searching nothing. */
  const cancel = () => {
    const drag = dragging.current;
    if (drag != null && svgRef.current?.hasPointerCapture(drag.pointerId)) {
      svgRef.current.releasePointerCapture(drag.pointerId);
    }
    dragging.current = null;
    setSpan(null);
  };

  const onKeyDown = (e: KeyboardEvent<SVGSVGElement>) => {
    if (bars.length === 0) return;
    const move = (to: number) => {
      const i = Math.min(bars.length - 1, Math.max(0, to));
      e.preventDefault();
      setHasFocus(true);
      setFocus(i);
      // Shift extends a pick from where it, or the focus, was.
      setSpan(s => (e.shiftKey ? {from: s?.from ?? focus, to: i} : null));
    };
    switch (e.key) {
      case 'ArrowLeft':
        return move(focus - 1);
      case 'ArrowRight':
        return move(focus + 1);
      case 'Home':
        return move(0);
      case 'End':
        return move(bars.length - 1);
      case 'Enter':
      case ' ':
        e.preventDefault();
        if (dragging.current != null) return;
        return search(span ?? {from: focus, to: focus});
      case 'Escape':
        if (span != null || dragging.current != null) {
          e.preventDefault();
          cancel();
        }
        return;
      case '-':
      case '−':
        if (wider != null) {
          e.preventDefault();
          onRangeChange(wider.after, wider.before);
        }
        return;
    }
  };

  const files = (n: number) => `${count(n)} ${n === 1 ? 'file' : 'files'}`;
  /** The bars picked, or the one at `i`, in words. */
  const describe = (i: number | null): string | null => {
    if (span != null && span.from !== span.to) {
      const lo = bars[Math.min(span.from, span.to)];
      const hi = bars[Math.max(span.from, span.to)];
      if (lo != null && hi != null) {
        const n = bars
          .slice(Math.min(span.from, span.to), Math.max(span.from, span.to) + 1)
          .reduce((sum, b) => sum + b.count, 0);
        return `${periodName(lo.period)} – ${periodName(hi.period)} · ${files(n)}`;
      }
    }
    const b = i == null ? null : bars[i];
    return b == null ? null : `${periodName(b.period)} · ${files(b.count)}`;
  };
  const readout = describe(hover ?? (hasFocus ? focus : null));

  const notes = [
    undated > 0 ? `${count(undated)} without a date` : null,
    imprecise > 0
      ? `${count(imprecise)} dated less precisely than a ${shownUnit}, not shown`
      : null,
  ].filter(n => n != null);

  /** A bar with a rounded top, standing on the baseline. */
  const barPath = (x: number, h: number) => {
    const r = Math.min(RADIUS, barWidth / 2, h);
    const y = PLOT_HEIGHT - h;
    return `M${x},${PLOT_HEIGHT}V${y + r}Q${x},${y} ${x + r},${y}H${x + barWidth - r}Q${x + barWidth},${y} ${x + barWidth},${y + r}V${PLOT_HEIGHT}Z`;
  };

  return (
    <VStack gap={1}>
      <HStack gap={2} vAlign="center" wrap="wrap">
        <StackItem size="fill">
          <Text type="supporting" color="secondary" maxLines={1} hasTabularNumbers>
            {error != null
              ? 'The timeline did not load.'
              : (readout ??
                (bars.length > 0
                  ? `Taken, by ${shownUnit}. Click a bar or drag across several to search them.`
                  : undated > 0 && imprecise === 0
                    ? 'No file found has a capture time.'
                    : null))}
          </Text>
        </StackItem>
        {/* A bad query fails again: the search above says why. */}
        {error != null && error.status !== 400 && (
          <Button label="Retry" variant="ghost" size="sm" onClick={() => setRetry(r => r + 1)} />
        )}
        {error == null && notes.length > 0 && (
          <Text type="supporting" color="secondary" hasTabularNumbers>
            {notes.join(' · ')}
          </Text>
        )}
        {wider != null && (
          <Button
            label={wider.after === '' ? 'All time' : `Show ${periodName(wider.after)}`}
            tooltip="Widen the dates searched (−)"
            icon={<Icon icon={ZoomOut} size="sm" />}
            variant="ghost"
            size="sm"
            onClick={() => onRangeChange(wider.after, wider.before)}
          />
        )}
      </HStack>
      {isDrawn && (
        <svg
          ref={svgRef}
          width="100%"
          height={PLOT_HEIGHT + AXIS_HEIGHT}
          tabIndex={0}
          role="slider"
          aria-label={`Files taken, by ${shownUnit}. Arrow keys pick a ${shownUnit}, Shift and arrows several, Enter searches them, minus widens.`}
          aria-valuemin={0}
          aria-valuemax={bars.length - 1}
          aria-valuenow={focus}
          aria-valuetext={describe(focus) ?? undefined}
          // A sideways drag picks bars, on a touch screen too, and selects no
          // label text; scrolling up and down still scrolls. No prop or token says this.
          style={{touchAction: 'pan-y', cursor: 'pointer', outline: 'none', userSelect: 'none'}}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={e => {
            if (dragging.current?.pointerId !== e.pointerId) return;
            dragging.current = null;
            setSpan(null);
          }}
          onPointerLeave={() => setHover(null)}
          onKeyDown={onKeyDown}
          // The focused bar is marked for the keyboard, not after a click.
          onFocus={e => setHasFocus(e.currentTarget.matches(':focus-visible'))}
          onBlur={() => {
            setHasFocus(false);
            cancel();
          }}>
          {/* Drawn once laid out: until then every bar would be at the left. */}
          {width > 0 && <line x1={0} x2={width} y1={PLOT_HEIGHT + 0.5} y2={PLOT_HEIGHT + 0.5} stroke={color.axis} />}
          {width > 0 && bars.map((b, i) => {
            const x = i * slot + GAP / 2;
            // Any file at all shows: at least a sliver.
            const h = b.count === 0 ? 0 : Math.max(2, (b.count / max) * (PLOT_HEIGHT - RADIUS));
            const isLit = inSpan(i) && (hover == null || hover === i || span != null);
            return (
              <g key={b.period}>
                {h > 0 && (
                  <path
                    d={barPath(x, h)}
                    fill={isLit || span == null ? color.bar : color.muted}
                    opacity={isLit ? 1 : 0.55}
                  />
                )}
                {hasFocus && i === focus && (
                  <rect
                    x={x - 1}
                    y={1}
                    width={barWidth + 2}
                    height={PLOT_HEIGHT - 1}
                    rx={RADIUS}
                    fill="none"
                    stroke={color.focus}
                    strokeWidth={2}
                  />
                )}
                {ticks.has(i) && (
                  <text
                    x={x}
                    y={PLOT_HEIGHT + AXIS_HEIGHT - 4}
                    fill={color.label}
                    fontSize="0.75rem"
                    fontVariant="tabular-nums">
                    {ticks.get(i)}
                  </text>
                )}
              </g>
            );
          })}
        </svg>
      )}
    </VStack>
  );
}
