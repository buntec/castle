import {useEffect, useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Switch} from '@astryxdesign/core/Switch';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Slider} from '@astryxdesign/core/Slider';
import {Text} from '@astryxdesign/core/Text';
import {ArrowLeft, ArrowRight, Crosshair, RotateCw, ZoomIn, ZoomOut} from 'lucide-react';
import {
  clampPoint,
  contain,
  editableCorners,
  frame,
  inverse,
  project,
  validCorners,
  type Corners,
} from './geometry';
import type {Edits, Page, Point} from './pages';
import {renderPage, type Rendered} from './render';
import {
  preferredPreset,
  presets,
  resetEdits,
  sameEdits,
  toneFilter,
  type Placement,
} from './review';

// The displayed image owns its URL independently of the next render job.
// Keep the same img in place so it displays the last frame during a change.
export function useImage(blob?: Blob) {
  const image = useRef<HTMLImageElement>(null);
  useLayoutEffect(() => {
    if (!blob || !image.current) return;
    const url = URL.createObjectURL(blob);
    image.current.src = url;
    return () => URL.revokeObjectURL(url);
  }, [blob]);
  return image;
}

function usePreview(page: Page, cropping: boolean) {
  const [result, setResult] = useState<{page: Page; preview?: Rendered}>();
  // Moving a page to another document leaves its picture alone.
  const current = result?.page.original === page.original && result.page.edits === page.edits;
  useEffect(() => {
    if (cropping || current) return;
    const controller = new AbortController();
    // Coalesce slider motion before starting another full-resolution worker.
    const timer = window.setTimeout(
      () =>
        renderPage(page, controller.signal).then(
          (preview) => {
            if (!controller.signal.aborted) setResult({page, preview});
          },
          () => {
            if (!controller.signal.aborted) setResult({page});
          },
        ),
      result ? 90 : 0,
    );
    return () => {
      clearTimeout(timer);
      controller.abort();
    };
  }, [page, cropping, result, current]);
  return {
    pending: !cropping && !current,
    preview: result?.page.original === page.original ? result.preview : undefined,
    filter: result && toneFilter(result.page.edits, page.edits),
  };
}

type EditorProps = {
  page: Page;
  crop: Corners | null;
  setCrop: (corners: Corners | null) => void;
  index: number;
  count: number;
  insertionLimit: string | null;
  captureDisabled: boolean;
  onPreset: (preset: Edits['preset']) => void;
  onChange: (edits: Edits, group?: symbol) => void;
  onMove: (step: -1 | 1) => void;
  onCapture: (placement: Placement) => void;
  onDelete: () => void;
  allMatch: boolean;
  onApply: () => void;
};

export function PageEditor({
  page,
  crop,
  setCrop,
  index,
  count,
  insertionLimit,
  captureDisabled,
  onPreset,
  onChange,
  onMove,
  onCapture,
  onDelete,
  allMatch,
  onApply,
}: EditorProps) {
  const {edits} = page;
  const [panel, setPanel] = useState('edit');
  const {pending, preview, filter} = usePreview(page, !!crop);
  const defaults = resetEdits(page);
  const original = edits.preset === 'original';
  const auto = edits.autoRotate ?? edits.rotation === 0;
  // A previous preset or crop can have a different automatic orientation.
  const resolvingRotation = auto && pending;
  // Count rapid manual turns from the latest edit even while rendering.
  const rotation = auto ? (preview?.rotation ?? 0) : edits.rotation;
  const update = (change: Partial<Edits>) => onChange({...edits, ...change});
  const adjusting = useRef<{key: string; group: symbol} | null>(null);

  return (
    <section
      aria-label="Edit page"
      style={{
        display: 'grid',
        gridTemplateRows: 'minmax(9rem, 1fr) auto',
        gridTemplateColumns: 'minmax(0, 1fr)',
        gap: 'var(--spacing-2)',
        minHeight: 0,
        overflow: 'auto',
      }}>
      {crop ? (
        <Crop page={page} corners={crop} onChange={setCrop} />
      ) : (
        <Preview page={page} pending={pending} preview={preview} filter={filter} />
      )}
      <VStack gap={2} hAlign="center">
        {crop ? (
          <HStack hAlign="center" vAlign="center" wrap="wrap" gap={2}>
            <InfoTip content="Drag each corner onto the page or use the arrow keys. Hold Shift for larger steps." />
            <Button label="Cancel" onClick={() => setCrop(null)} />
            <Button label="Full frame" onClick={() => setCrop(frame(page))} />
            <Button
              label="Apply crop"
              variant="primary"
              onClick={() => {
                update({corners: crop});
                setCrop(null);
              }}
            />
          </HStack>
        ) : (
          <>
            <HStack hAlign="center" vAlign="center" wrap="wrap" gap={2}>
              <SegmentedControl label="Page tools" size="sm" value={panel} onChange={setPanel}>
                <SegmentedControlItem value="edit" label="Edit" />
                <SegmentedControlItem value="adjust" label="Adjust" />
                <SegmentedControlItem value="pages" label="Pages" />
              </SegmentedControl>
              <Button
                label="Reset"
                size="sm"
                isDisabled={sameEdits(edits, defaults)}
                onClick={() => onChange(defaults)}
              />
            </HStack>
            {panel === 'edit' && (
              <HStack hAlign="center" vAlign="center" wrap="wrap" gap={2}>
                <Selector
                  label="Preset"
                  labelTooltip="Original skips all edits. Colour lightly corrects lighting. Document keeps colour while enhancing print. Grayscale removes colour. Black & white separates ink from paper. Castle remembers the last preset for new captures."
                  width="10rem"
                  options={presets}
                  value={edits.preset}
                  onChange={(value) => {
                    const preset = preferredPreset(value);
                    onPreset(preset);
                    update({preset});
                  }}
                />
                {!original && (
                  <>
                    <Button
                      label="Crop"
                      onClick={() => setCrop(editableCorners(page, edits.corners))}
                    />
                    <Button
                      label="Rotate clockwise"
                      isIconOnly
                      icon={<Icon icon={RotateCw} />}
                      isDisabled={!preview || resolvingRotation}
                      onClick={() =>
                        preview &&
                        update({
                          autoRotate: false,
                          rotation: ((rotation + 90) % 360) as Edits['rotation'],
                        })
                      }
                    />
                    <Switch
                      label="Auto rotate"
                      labelTooltip="Estimate text direction. Turn off to keep the current orientation."
                      isDisabled={resolvingRotation}
                      value={auto}
                      onChange={(enabled) =>
                        update({autoRotate: enabled, rotation: enabled ? 0 : rotation})
                      }
                    />
                    <Switch
                      label="Deskew"
                      labelTooltip="Straighten small tilts in lines of print."
                      value={edits.deskew ?? true}
                      onChange={(deskew) => update({deskew})}
                    />
                  </>
                )}
              </HStack>
            )}
            {panel === 'adjust' && (
              <HStack hAlign="center" vAlign="center" wrap="wrap" gap={3}>
                {original ? (
                  <Text>Original skips adjustments</Text>
                ) : (
                  (['brightness', 'contrast'] as const).map((key) => (
                    <Slider
                      key={key}
                      label={key === 'brightness' ? 'Brightness' : 'Contrast'}
                      min={-100}
                      max={100}
                      value={edits[key]}
                      valueDisplay="text"
                      width="clamp(8rem, 38vw, 16rem)"
                      onChange={(value: number) => {
                        const next = {...edits, [key]: value};
                        if (adjusting.current?.key !== key)
                          adjusting.current = {key, group: Symbol(key)};
                        onChange(next, adjusting.current.group);
                      }}
                      onChangeEnd={() => {
                        adjusting.current = null;
                      }}
                    />
                  ))
                )}
                <HStack gap={1} vAlign="center">
                  <Button
                    label={count > 1 && allMatch ? 'All pages match' : 'Apply to all'}
                    isDisabled={allMatch}
                    onClick={onApply}
                  />
                  <InfoTip content="Copy the preset, brightness and contrast to every page. Keep individual crops, rotation and deskew settings." />
                </HStack>
              </HStack>
            )}
            {panel === 'pages' && insertionLimit && <output>{insertionLimit}</output>}
            {panel === 'pages' && (
              <HStack hAlign="center" vAlign="center" wrap="wrap" gap={2}>
                <Button
                  label="Move left"
                  isIconOnly
                  icon={<Icon icon={ArrowLeft} />}
                  isDisabled={index === 0}
                  onClick={() => onMove(-1)}
                />
                <Button
                  label="Move right"
                  isIconOnly
                  icon={<Icon icon={ArrowRight} />}
                  isDisabled={index === count - 1}
                  onClick={() => onMove(1)}
                />
                <Button
                  label="Insert before"
                  isDisabled={captureDisabled || !!insertionLimit}
                  onClick={() => onCapture('before')}
                />
                <Button
                  label="Insert after"
                  isDisabled={captureDisabled || !!insertionLimit}
                  onClick={() => onCapture('after')}
                />
                <Button
                  label="Retake"
                  isDisabled={captureDisabled}
                  onClick={() => onCapture('retake')}
                />
                <Button label="Delete" variant="destructive" onClick={onDelete} />
              </HStack>
            )}
          </>
        )}
      </VStack>
    </section>
  );
}

function Preview({
  page,
  preview,
  pending,
  filter,
}: {
  page: Page;
  preview?: Rendered;
  pending: boolean;
  filter?: string;
}) {
  const [zoom, setZoom] = useState(1);
  const [compare, setCompare] = useState<Page | null>(null);
  // An edit ends comparison. Undo can later restore the exact Page object.
  if (compare && compare !== page) setCompare(null);
  const comparing = compare === page;
  // A slider can interrupt even the first render. The thumbnail provides
  // immediate feedback without decoding a second full-size capture.
  const thumbnail = !comparing && pending && !preview;
  const source = comparing || thumbnail ? page : preview;
  const adjustment = thumbnail
    ? toneFilter({...page.edits, brightness: 0, contrast: 0}, page.edits)
    : filter;
  const image = useImage(comparing ? page.original : preview?.blob);
  const viewport = useRef<HTMLElement>(null);
  const [size, setSize] = useState({width: 0, height: 0});
  useLayoutEffect(() => {
    const observer = new ResizeObserver(([entry]) => setSize(entry.contentRect));
    observer.observe(viewport.current!);
    return () => observer.disconnect();
  }, []);
  const scale = source && contain(source, size)[4] * zoom;
  const width = source && scale && source.width * scale;
  const height = source && scale && source.height * scale;
  // Preserve the point being inspected when zooming in further.
  const centre = useRef({x: 0.5, y: 0.5});
  useLayoutEffect(() => {
    const box = viewport.current!;
    box.scrollLeft = box.scrollWidth * centre.current.x - box.clientWidth / 2;
    box.scrollTop = box.scrollHeight * centre.current.y - box.clientHeight / 2;
  }, [width, height]);

  return (
    <section
      aria-label="Page preview"
      aria-busy={pending}
      style={{
        display: 'grid',
        gridTemplateRows: 'minmax(0,1fr) auto',
        gridTemplateColumns: 'minmax(0,1fr)',
        position: 'relative',
        gap: 'var(--spacing-1)',
      }}>
      <section
        ref={viewport}
        aria-label="Pan page"
        tabIndex={zoom > 1 ? 0 : -1}
        onScroll={({currentTarget: box}) => {
          centre.current = {
            x: (box.scrollLeft + box.clientWidth / 2) / box.scrollWidth,
            y: (box.scrollTop + box.clientHeight / 2) / box.scrollHeight,
          };
        }}
        style={{
          overflow: 'auto',
          display: 'flex',
          overscrollBehavior: 'contain',
          background: 'var(--color-background-muted)',
          borderRadius: 'var(--radius-element)',
        }}>
        {source && (
          <img
            ref={image}
            draggable={false}
            src={thumbnail ? page.thumbnail : undefined}
            alt={
              comparing ? 'Original capture' : thumbnail ? 'Capture thumbnail' : 'Processed page'
            }
            style={{
              width,
              height,
              filter: comparing ? undefined : adjustment,
              maxWidth: 'none',
              maxHeight: 'none',
              flex: 'none',
              margin: 'auto',
            }}
          />
        )}
      </section>
      {!comparing && (pending || !preview) && (
        <output
          style={{
            position: 'absolute',
            top: 'var(--spacing-2)',
            left: '50%',
            transform: 'translateX(-50%)',
            background: 'var(--color-background-surface)',
            padding: 'var(--spacing-2)',
            borderRadius: 'var(--radius-element)',
            textAlign: 'center',
          }}>
          {pending ? 'Processing…' : 'Processing failed. Try Crop, Original or a lower resolution.'}
        </output>
      )}
      <HStack gap={2} hAlign="center" vAlign="center" wrap="wrap">
        <Button
          label="Zoom out"
          size="sm"
          isIconOnly
          icon={<Icon icon={ZoomOut} />}
          isDisabled={zoom === 1}
          onClick={() => setZoom(zoom / 2)}
        />
        <Button
          label={zoom === 1 ? 'Fit' : zoom + '×'}
          size="sm"
          aria-label="Fit page"
          onClick={() => setZoom(1)}
        />
        <Button
          label="Zoom in"
          size="sm"
          isIconOnly
          icon={<Icon icon={ZoomIn} />}
          isDisabled={zoom === 8}
          onClick={() => setZoom(zoom * 2)}
        />
        {page.edits.preset !== 'original' && (
          <Button
            label={comparing ? 'Show edits' : 'Show original'}
            size="sm"
            onClick={() => setCompare(comparing ? null : page)}
          />
        )}
      </HStack>
    </section>
  );
}

function Crop({
  page,
  corners,
  onChange,
}: {
  page: Page;
  corners: Corners;
  onChange: (next: Corners) => void;
}) {
  const image = useImage(page.original);
  const [active, setActive] = useState<number | null>(null);
  const loupe = useRef<HTMLCanvasElement>(null);
  const firstCorner = useRef<HTMLButtonElement>(null);
  const grab = useRef<Point>({x: 0, y: 0});
  const [size, setSize] = useState({width: 0, height: 0});
  useLayoutEffect(() => {
    const source = image.current!;
    setSize(source.getBoundingClientRect());
    firstCorner.current?.focus({preventScroll: true});
    const observer = new ResizeObserver(([entry]) => setSize(entry.contentRect));
    observer.observe(source);
    return () => observer.disconnect();
  }, []);
  const matrix = contain(page, size);
  const points = corners.map((point) => project(matrix, point));
  useLayoutEffect(() => {
    const canvas = loupe.current;
    const source = image.current;
    if (active === null || !canvas || !source || !matrix[4]) return;
    const {x, y} = corners[active];
    const scale = matrix[4] * 4;
    const context = canvas.getContext('2d');
    if (!context) return;
    function draw() {
      if (!source?.naturalWidth || !canvas || !context) return;
      const side = canvas.clientWidth;
      canvas.width = canvas.height = Math.round(side * devicePixelRatio);
      context.scale(devicePixelRatio, devicePixelRatio);
      context.drawImage(
        source,
        side / 2 - x * scale,
        side / 2 - y * scale,
        page.width * scale,
        page.height * scale,
      );
    }
    draw();
    source.addEventListener('load', draw);
    return () => source.removeEventListener('load', draw);
  }, [active, corners, matrix[4], page]);
  function move(i: number, point: Point) {
    const next: Corners = [...corners];
    next[i] = clampPoint(page, point);
    if (validCorners(page, next)) onChange(next);
  }
  return (
    <section aria-label="Crop" style={{position: 'relative', margin: 'var(--spacing-6)'}}>
      <img
        ref={image}
        draggable={false}
        alt="Original capture"
        style={{position: 'absolute', width: '100%', height: '100%', objectFit: 'contain'}}
      />
      <svg
        aria-hidden
        style={{position: 'absolute', width: '100%', height: '100%', pointerEvents: 'none'}}>
        <polygon
          points={points.map(({x, y}) => `${x},${y}`).join(' ')}
          stroke="var(--color-accent)"
          strokeWidth={3}
          fill="none"
        />
      </svg>
      {active !== null && (
        <section
          aria-hidden
          style={{
            position: 'absolute',
            top: 0,
            left: points[active].x > size.width / 2 ? 0 : undefined,
            right: points[active].x <= size.width / 2 ? 0 : undefined,
            width: 'min(7rem, 40%, 35dvh)',
            aspectRatio: 1,
            background: 'var(--color-background-surface)',
            border: 'solid var(--color-accent)',
            borderRadius: '50%',
            overflow: 'hidden',
            pointerEvents: 'none',
            zIndex: 1,
          }}>
          <canvas ref={loupe} style={{width: '100%', height: '100%'}} />
          <svg viewBox="0 0 100 100" style={{position: 'absolute', inset: 0}}>
            <path
              d="M30 50H47 M53 50H70 M50 30V47 M50 53V70"
              stroke="var(--color-accent)"
              strokeWidth={2}
            />
          </svg>
        </section>
      )}
      {points.map(({x, y}, i) => (
        <section
          key={i}
          style={{
            position: 'absolute',
            left: x,
            top: y,
            transform: 'translate(-50%, -50%)',
            touchAction: 'none',
          }}
          onFocus={(event) => {
            if (event.target.matches(':focus-visible')) setActive(i);
          }}
          onBlur={() => setActive(null)}
          onLostPointerCapture={() => setActive(null)}
          onPointerDown={(event) => {
            if (!event.isPrimary || event.button !== 0) return;
            setActive(i);
            // Keep the corner under the same part of the finger or mouse.
            const rect = event.currentTarget.getBoundingClientRect();
            grab.current = {
              x: event.clientX - rect.left - rect.width / 2,
              y: event.clientY - rect.top - rect.height / 2,
            };
            event.currentTarget.setPointerCapture(event.pointerId);
          }}
          onPointerMove={(event) => {
            if (!event.currentTarget.hasPointerCapture(event.pointerId)) return;
            const {left, top} = image.current!.getBoundingClientRect();
            move(
              i,
              project(inverse(matrix), {
                x: event.clientX - left - grab.current.x,
                y: event.clientY - top - grab.current.y,
              }),
            );
          }}
          onKeyDown={(event) => {
            const dx = Number(event.key === 'ArrowRight') - Number(event.key === 'ArrowLeft');
            const dy = Number(event.key === 'ArrowDown') - Number(event.key === 'ArrowUp');
            if (!dx && !dy) return;
            event.preventDefault();
            if (!matrix[4]) return;
            setActive(i);
            const step = (event.shiftKey ? 10 : 1) / matrix[4];
            move(i, {x: corners[i].x + dx * step, y: corners[i].y + dy * step});
          }}>
          <Button
            ref={i === 0 ? firstCorner : undefined}
            aria-description={`X ${Math.round(corners[i].x)} of ${page.width}, Y ${Math.round(corners[i].y)} of ${page.height}. Use arrow keys to move, Shift for larger steps.`}
            label={['Top left', 'Top right', 'Bottom right', 'Bottom left'][i] + ' corner'}
            isIconOnly
            variant="primary"
            icon={<Icon icon={Crosshair} />}
          />
        </section>
      ))}
    </section>
  );
}
