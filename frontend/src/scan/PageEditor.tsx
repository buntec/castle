import {useEffect, useLayoutEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Switch} from '@astryxdesign/core/Switch';
import {Crosshair, RotateCw} from 'lucide-react';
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

const presets = [
  {value: 'original', label: 'Original'},
  {value: 'colour', label: 'Colour'},
  {value: 'document', label: 'Document'},
  {value: 'grayscale', label: 'Grayscale'},
  {value: 'bw', label: 'Black & white'},
];

// The displayed image owns its URL independently of the next render job.
// Keep the same img in place so it displays the last frame during a change.
function useImage(blob?: Blob) {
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
  useEffect(() => {
    if (cropping || result?.page === page) return;
    const controller = new AbortController();
    renderPage(page, controller.signal).then(
      (preview) => {
        if (!controller.signal.aborted) setResult({page, preview});
      },
      () => {
        if (!controller.signal.aborted) setResult({page});
      },
    );
    return () => controller.abort();
  }, [page, cropping, result]);
  return {
    pending: !cropping && result?.page !== page,
    preview: result?.page.original === page.original ? result.preview : undefined,
  };
}

export function PageEditor({page, onChange}: {page: Page; onChange: (edits: Edits) => void}) {
  const {edits} = page;
  const [crop, setCrop] = useState<Corners | null>(null);
  const {pending, preview} = usePreview(page, !!crop);
  const image = useImage(crop ? undefined : preview?.blob);
  const original = edits.preset === 'original';
  const auto = edits.autoRotate ?? edits.rotation === 0;
  // Count rapid manual turns from the latest edit even while rendering.
  const rotation = auto ? (preview?.rotation ?? 0) : edits.rotation;
  const update = (change: Partial<Edits>) => onChange({...edits, ...change});
  return (
    <section
      aria-label="Edit page"
      style={{
        display: 'grid',
        gridTemplateRows: 'minmax(10rem, 1fr) auto',
        gap: 'var(--spacing-2)',
        minHeight: 0,
        overflow: 'auto',
      }}>
      {crop ? (
        <Crop page={page} corners={crop} onChange={setCrop} />
      ) : (
        <section
          aria-label="Page preview"
          aria-busy={pending}
          style={{position: 'relative', minHeight: 0}}>
          {preview && (
            <img
              ref={image}
              alt="Processed page"
              style={{position: 'absolute', width: '100%', height: '100%', objectFit: 'contain'}}
            />
          )}
          {(pending || !preview) && (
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
              {pending
                ? 'Processing…'
                : 'Processing failed. Try Crop, Original or a lower resolution.'}
            </output>
          )}
        </section>
      )}
      <HStack hAlign="center" vAlign="center" wrap="wrap" gap={2}>
        {crop ? (
          <>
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
          </>
        ) : (
          <>
            <Selector
              label="Preset"
              labelTooltip="Original skips all edits. Colour lightly corrects lighting. Document keeps colour while enhancing print. Grayscale removes colour. Black & white separates ink from paper."
              width="10rem"
              options={presets}
              value={edits.preset}
              onChange={(preset) => update({preset: preset as Edits['preset']})}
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
                  isDisabled={!preview}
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
          </>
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
  const grab = useRef<Point>({x: 0, y: 0});
  const [size, setSize] = useState({width: 0, height: 0});
  useEffect(() => {
    const observer = new ResizeObserver(([entry]) => setSize(entry.contentRect));
    observer.observe(image.current!);
    return () => observer.disconnect();
  }, []);
  const matrix = contain(page, size);
  const points = corners.map((point) => project(matrix, point));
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
          onPointerDown={(event) => {
            if (!event.isPrimary || event.button !== 0) return;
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
            const step = (event.shiftKey ? 10 : 1) / matrix[4];
            move(i, {x: corners[i].x + dx * step, y: corners[i].y + dy * step});
          }}>
          <Button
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
