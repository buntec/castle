import {useEffect, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Switch} from '@astryxdesign/core/Switch';
import {Crosshair, RotateCw} from 'lucide-react';
import {contain, frame, inverse, project, validCorners, type Corners} from './geometry';
import type {Edits, Page, Point} from './pages';
import {renderPage, type Rendered} from './render';

const presets = [
  {value: 'original', label: 'Original'},
  {value: 'colour', label: 'Colour'},
  {value: 'document', label: 'Document'},
  {value: 'grayscale', label: 'Grayscale'},
  {value: 'bw', label: 'Black & white'},
];

function usePreview(page: Page, cropping: boolean) {
  const [result, setResult] = useState<{
    page: Page;
    cropping: boolean;
    preview?: Rendered;
    url?: string;
    error?: string;
  }>();
  useEffect(() => {
    const controller = new AbortController();
    let url: string | undefined;
    const request = cropping
      ? {...page, edits: {...page.edits, preset: 'original' as const}}
      : page;
    renderPage(request, controller.signal)
      .then((preview) => {
        if (controller.signal.aborted) return;
        url = URL.createObjectURL(preview.blob);
        setResult({page, cropping, preview, url});
      })
      .catch(() => {
        if (!controller.signal.aborted)
          setResult({
            page,
            cropping,
            error: 'Processing failed. Try Original or a lower resolution.',
          });
      });
    return () => {
      controller.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [page, cropping]);
  return result?.page === page && result.cropping === cropping ? result : undefined;
}

export function PageEditor({page, onChange}: {page: Page; onChange: (edits: Edits) => void}) {
  const {edits} = page;
  const [crop, setCrop] = useState<Corners | null>(null);
  const result = usePreview(page, !!crop);
  const preview = result?.preview;
  const original = edits.preset === 'original';
  const auto = edits.autoRotate ?? edits.rotation === 0;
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
      {!result?.url ? (
        <output style={{alignSelf: 'center', textAlign: 'center'}}>
          {result?.error ?? 'Processing…'}
        </output>
      ) : crop ? (
        <Crop page={page} url={result.url} corners={crop} onChange={setCrop} />
      ) : (
        <img
          alt="Processed page"
          src={result.url}
          style={{width: '100%', height: '100%', objectFit: 'contain'}}
        />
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
              isLabelHidden
              width="10rem"
              options={presets}
              value={edits.preset}
              onChange={(preset) => update({preset: preset as Edits['preset']})}
            />
            <InfoTip content="Original skips all edits. Colour lightly corrects lighting. Document keeps colour while enhancing print. Auto rotate uses text direction and Deskew straightens tilted lines." />
            {!original && (
              <>
                <Button label="Crop" onClick={() => setCrop(edits.corners ?? frame(page))} />
                <Button
                  label="Rotate clockwise"
                  isIconOnly
                  icon={<Icon icon={RotateCw} />}
                  isDisabled={!preview}
                  onClick={() =>
                    preview &&
                    update({
                      autoRotate: false,
                      rotation: ((preview.rotation + 90) % 360) as Edits['rotation'],
                    })
                  }
                />
                <Switch
                  label="Auto rotate"
                  value={auto}
                  onChange={(enabled) => update({autoRotate: enabled, rotation: 0})}
                />
                <Switch
                  label="Deskew"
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
  url,
  onChange,
}: {
  page: Page;
  corners: Corners;
  url: string;
  onChange: (next: Corners) => void;
}) {
  const image = useRef<HTMLImageElement>(null);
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
    next[i] = {
      x: Math.max(0, Math.min(page.width, point.x)),
      y: Math.max(0, Math.min(page.height, point.y)),
    };
    if (validCorners(page, next)) onChange(next);
  }
  return (
    <section aria-label="Crop" style={{position: 'relative', margin: 'var(--spacing-6)'}}>
      <img
        ref={image}
        src={url}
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
          onPointerDown={(event) => event.currentTarget.setPointerCapture(event.pointerId)}
          onPointerMove={(event) => {
            if (!event.currentTarget.hasPointerCapture(event.pointerId)) return;
            const {left, top} = image.current!.getBoundingClientRect();
            move(i, project(inverse(matrix), {x: event.clientX - left, y: event.clientY - top}));
          }}
          onKeyDown={(event) => {
            const dx = Number(event.key === 'ArrowRight') - Number(event.key === 'ArrowLeft');
            const dy = Number(event.key === 'ArrowDown') - Number(event.key === 'ArrowUp');
            if (!dx && !dy) return;
            event.preventDefault();
            const step = event.shiftKey ? 10 : 1;
            move(i, {x: corners[i].x + dx * step, y: corners[i].y + dy * step});
          }}>
          <Button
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
