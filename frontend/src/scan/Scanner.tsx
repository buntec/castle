import {useEffect, useEffectEvent, useRef, useState} from 'react';
import {AlertDialog} from '@astryxdesign/core/AlertDialog';
import {SegmentedControl, SegmentedControlItem} from '@astryxdesign/core/SegmentedControl';
import {Button} from '@astryxdesign/core/Button';
import {Dialog} from '@astryxdesign/core/Dialog';
import {Icon} from '@astryxdesign/core/Icon';
import {InfoTip} from '@astryxdesign/core/InfoTip';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Selector} from '@astryxdesign/core/Selector';
import {Switch} from '@astryxdesign/core/Switch';
import {Text} from '@astryxdesign/core/Text';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {Camera, Settings, X} from 'lucide-react';
import {readStored, writeStored} from '../storage';
import {CAMERA_KEY, resolutions, useCamera} from './camera';
import {inspectCapture, type Detection} from './detection';
import {announceStatus, Guide} from './guidance';
import {useGuidance} from './useGuidance';
import {appendPage, capture, type Page} from './pages';
import {PageEditor} from './PageEditor';

// Keep capture choices for this scan across editor visits. The stream,
// torch and any pending countdown still end with the viewfinder.
function useCaptureSettings() {
  const [mobile] = useState(() => matchMedia('(pointer: coarse)').matches);
  const [device, setDevice] = useState(() => (mobile ? '' : (readStored(CAMERA_KEY) ?? '')));
  const [resolution, setResolution] = useState(resolutions[0]);
  const [mirror, setMirror] = useState(false);
  const [timer, setTimer] = useState(false);
  return {mobile, device, setDevice, resolution, setResolution, mirror, setMirror, timer, setTimer};
}

export default function Scanner({onClose}: {onClose: () => void}) {
  const captureSettings = useCaptureSettings();
  const [pages, setPages] = useState<Page[]>([]);
  const [guide] = useState(() => new Guide());
  const [editing, setEditing] = useState<string | null>(null);
  const selectedIndex = pages.findIndex((page) => page.id === editing);
  const selected = pages[selectedIndex];
  const strip = useRef<HTMLElement>(null);
  useEffect(() => {
    const row = strip.current;
    if (!row) return;
    const target = selectedIndex < 0 ? row.lastElementChild : row.children[selectedIndex];
    if (!target) return;
    // The new image may still be decoding when React commits the row.
    // Its width and the available space can also change on rotation.
    const observer = new ResizeObserver(() => {
      if (selectedIndex < 0) {
        row.scrollLeft = row.scrollWidth;
      } else {
        target.scrollIntoView({block: 'nearest', inline: 'nearest'});
      }
    });
    observer.observe(target);
    observer.observe(row);
    return () => observer.disconnect();
  }, [pages.length, selectedIndex]);
  const [phone, setPhone] = useState(false);
  const [discard, setDiscard] = useState(false);
  const close = () => {
    if (pages.length) setDiscard(true);
    else onClose();
  };
  useEffect(() => {
    if (!pages.length) return;
    const warn = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [pages.length]);

  return (
    <Dialog
      isOpen
      aria-label="Scan"
      variant="fullscreen"
      padding={0}
      onOpenChange={(open) => !open && close()}>
      <section
        style={{
          height: '100dvh',
          display: 'grid',
          gridTemplateRows: 'auto minmax(0, 1fr) auto',
          gridTemplateColumns: 'minmax(0, 1fr)',
          padding: 'var(--spacing-3)',
          gap: 'var(--spacing-2)',
        }}>
        <HStack vAlign="center" gap={1} hAlign="between">
          {selected ? (
            <Button label="Back" onClick={() => setEditing(null)} />
          ) : (
            <SegmentedControl
              label="Scan source"
              size="sm"
              value={phone ? 'phone' : 'camera'}
              onChange={(source) => setPhone(source === 'phone')}>
              <SegmentedControlItem value="camera" label="This camera" />
              <SegmentedControlItem value="phone" label="Use phone" />
            </SegmentedControl>
          )}
          <InfoTip content="Press Space in the preview to capture. Select a thumbnail to edit. Pages stay in this tab until closed. Saving is not available yet." />
          <Button
            label="Close scan"
            size="sm"
            isIconOnly
            icon={<Icon icon={X} />}
            variant="ghost"
            onClick={close}
          />
        </HStack>
        {selected ? (
          <PageEditor
            key={selected.id}
            page={selected}
            onChange={(edits) =>
              setPages((current) =>
                current.map((page) => (page.id === selected.id ? {...page, edits} : page)),
              )
            }
          />
        ) : phone ? (
          <VStack vAlign="center" hAlign="center">
            <Text>
              Phone pairing is unavailable. Open Castle over HTTPS on your phone and choose Scan →
              This camera.
            </Text>
          </VStack>
        ) : (
          <Viewfinder
            guide={guide}
            captureSettings={captureSettings}
            confirming={discard}
            pages={pages}
            onChange={setPages}
          />
        )}
        {pages.length > 0 && (
          <section
            ref={strip}
            aria-label="Scanned pages"
            style={{display: 'flex', overflowX: 'auto', gap: 'var(--spacing-2)'}}>
            {pages.map((page, i) => (
              <Button
                key={page.id}
                label={`Edit page ${i + 1}`}
                aria-current={page === selected ? 'page' : undefined}
                variant={page === selected ? 'primary' : 'ghost'}
                onClick={() => setEditing(page.id)}
                style={{height: 'auto', padding: 'var(--spacing-1)', flex: 'none'}}>
                <img
                  src={page.thumbnail}
                  alt={`Page ${i + 1}`}
                  style={{height: 'min(10dvh, 5rem)'}}
                />
              </Button>
            ))}
          </section>
        )}
      </section>
      <AlertDialog
        isOpen={discard}
        onOpenChange={setDiscard}
        title="Discard all scanned pages?"
        description="Closing this scan permanently discards the pages in this tab."
        actionLabel="Discard"
        onAction={onClose}
      />
    </Dialog>
  );
}

function Viewfinder({
  guide,
  captureSettings,
  confirming,
  pages,
  onChange,
}: {
  guide: Guide;
  captureSettings: ReturnType<typeof useCaptureSettings>;
  confirming: boolean;
  pages: Page[];
  onChange: (pages: Page[]) => void;
}) {
  const {mobile, device, setDevice, resolution, setResolution, mirror, setMirror, timer, setTimer} =
    captureSettings;
  const [attempt, setAttempt] = useState(0);
  const [video, setVideo] = useState<HTMLVideoElement | null>(null);
  const {stream, error, permanent, paused, devices, torch} = useCamera(
    video,
    device,
    resolution,
    mobile,
    attempt,
  );
  const track = stream?.getVideoTracks()[0];
  const [settings, setSettings] = useState(false);
  useEffect(() => {
    if (error && devices.length) setSettings(true);
  }, [error, devices.length]);
  const [lit, setLit] = useState(false);
  const [feedback, setFeedback] = useState('');
  const [warning, setWarning] = useState('');
  const [size, setSize] = useState({width: 0, height: 0});
  const [auto, setAuto] = useState(false);
  const [request, setRequest] = useState<number | Detection | null>(null);
  const remaining = typeof request === 'number' ? request : 0;
  const busy = request != null;
  const guidance = useGuidance(video, stream, guide, auto, busy || confirming, setRequest);
  const {page, state, hint} = guidance;
  const notice =
    error ??
    (paused
      ? 'Camera paused while the tab was hidden.'
      : !stream
        ? 'Starting camera…'
        : remaining
          ? String(remaining)
          : feedback);
  const status =
    notice ||
    (busy
      ? 'Capturing…'
      : [state, hint, page?.warn && 'OCR may miss text'].filter(Boolean).join(' · '));
  const [announcement, setAnnouncement] = useState('');
  useEffect(() => announceStatus(status, !!notice, setAnnouncement), [status, notice]);
  const color =
    state === 'Searching'
      ? 'var(--color-text-secondary)'
      : state === 'Adjust'
        ? 'var(--color-text-warning)'
        : 'var(--color-text-success)';

  useEffect(() => {
    setLit(false);
    setFeedback('');
    setWarning('');
    setRequest(null);
    if (stream) video?.focus();
  }, [stream, video]);

  const reportCapture = useEffectEvent((count: number, detection: Detection | null) => {
    // With no outline on a manual shot we cannot recognize this sheet
    // when the detector picks it up again.
    guide.last = detection;
    const pause = auto && !detection;
    if (pause) setAuto(false);
    setFeedback(`Captured page ${count}${pause ? ' · No outline. Auto capture paused.' : ''}`);
  });

  useEffect(() => {
    if (confirming) {
      setRequest(null);
      return;
    }
    if (request == null || !stream || !video || video.srcObject !== stream) return;
    setWarning('');
    setFeedback('');
    if (remaining > 0) {
      const timeout = window.setTimeout(() => setRequest(remaining - 1), 1000);
      return () => clearTimeout(timeout);
    }
    let cancelled = false;
    const automatic = typeof request !== 'number';
    let detected: Detection | null = null;
    capture(video, (canvas) => {
      detected = inspectCapture(canvas);
      if (automatic && !guide.accepts(request, detected, performance.now())) return false;
      return detected?.corners ?? null;
    })
      .then((page) => {
        if (cancelled || video.srcObject !== stream) return;
        setRequest(null);
        if (!page) return;
        const next = appendPage(pages, page);
        onChange(next);
        reportCapture(next.length, detected);
        video.animate([{opacity: 0.35}, {opacity: 1}], 250);
        if (!automatic) video.focus();
      })
      .catch((e: Error) => {
        if (cancelled) return;
        setRequest(null);
        setAuto(false);
        setWarning(e.message);
      });
    return () => {
      cancelled = true;
    };
  }, [confirming, remaining, request, video, stream, pages, onChange, guide]);

  useEffect(() => {
    if (!feedback) return;
    const timeout = window.setTimeout(() => setFeedback(''), 1800);
    return () => clearTimeout(timeout);
  }, [feedback]);

  const shoot = () => {
    if (!busy && stream) setRequest(timer ? 3 : 0);
  };
  async function toggleTorch(value: boolean) {
    if (!track) return;
    try {
      await track.applyConstraints({advanced: [{torch: value} as MediaTrackConstraintSet]});
      if (track.readyState !== 'live') return;
      const actual = (track.getSettings() as {torch?: boolean}).torch ?? value;
      setLit(actual);
      setWarning(actual === value ? '' : 'Torch setting was unavailable.');
    } catch {
      setWarning('Torch unavailable. Retry with another camera.');
    }
  }

  return (
    <section
      aria-label="This camera"
      style={{
        display: 'grid',
        gridTemplateRows: 'minmax(5rem, 1fr) auto auto auto',
        gridTemplateColumns: 'minmax(0, 1fr)',
        minHeight: 0,
        overflow: 'auto',
        gap: 'var(--spacing-2)',
      }}>
      <section style={{position: 'relative', transform: mirror ? 'scaleX(-1)' : undefined}}>
        <video
          muted
          playsInline
          ref={setVideo}
          tabIndex={0}
          aria-label="Camera preview"
          onResize={(e) =>
            setSize({width: e.currentTarget.videoWidth, height: e.currentTarget.videoHeight})
          }
          onKeyDown={(e) => {
            if (e.key === ' ') {
              e.preventDefault();
              if (!e.repeat) shoot();
            }
          }}
          style={{
            width: '100%',
            height: '100%',
            objectFit: 'contain',
            position: 'absolute',
            inset: 0,
          }}
        />
        {stream && !busy && size.width > 0 && size.height > 0 && (
          <svg
            aria-hidden="true"
            viewBox={`0 0 ${size.width} ${size.height}`}
            style={{
              position: 'absolute',
              inset: 0,
              width: '100%',
              height: '100%',
              pointerEvents: 'none',
            }}>
            {page ? (
              <polygon
                points={page.corners.map((p) => `${p.x},${p.y}`).join(' ')}
                fill="none"
                stroke={color}
                strokeWidth={3}
                vectorEffect="non-scaling-stroke"
              />
            ) : (
              <rect
                x="4%"
                y="4%"
                width="92%"
                height="92%"
                fill="none"
                stroke={color}
                strokeWidth={2}
                strokeDasharray="8 8"
                vectorEffect="non-scaling-stroke"
              />
            )}
          </svg>
        )}
      </section>
      <VStack gap={1} hAlign="center">
        <output
          aria-hidden="true"
          style={{textAlign: 'center', color: !notice && !busy ? color : undefined}}>
          {status}
        </output>
        <VisuallyHidden as="section">
          <output aria-live="polite" aria-atomic="true">
            {announcement}
          </output>
        </VisuallyHidden>
        {warning && (
          <output role="alert" style={{textAlign: 'center'}}>
            {warning}
          </output>
        )}
        {stream && (
          <HStack gap={3} hAlign="center" vAlign="center" wrap="wrap">
            <Switch
              label="Auto capture"
              value={auto}
              onChange={(value) => {
                setAuto(value);
                if (!value && typeof request === 'object') setRequest(null);
              }}
              labelTooltip="Turn on for continuous capture once steady. Turn off to pause. Remove each page before showing the next. The timer applies only to manual shots. For sharper text, move closer or raise the resolution."
            />
            <Text>
              {page ? `Page ≈ ${page.across} × ${page.down}` : `${size.width} × ${size.height}`}
            </Text>
          </HStack>
        )}
      </VStack>
      {!permanent && settings && (
        <HStack gap={3} wrap="wrap" hAlign="center" vAlign="center">
          {devices.length > 0 && (
            <Selector
              label="Camera"
              value={track?.getSettings().deviceId ?? device}
              options={devices.map((d, i) => ({
                value: d.deviceId,
                label: d.label || `Camera ${i + 1}`,
              }))}
              onChange={(id) => {
                if (!mobile) writeStored(CAMERA_KEY, id);
                setDevice(id);
                setAttempt((n) => n + 1);
              }}
            />
          )}
          <Selector
            label="Resolution"
            value={resolution}
            options={resolutions}
            onChange={setResolution}
            labelTooltip="The camera chooses the closest available size."
          />
          <Switch
            label="Mirror preview"
            value={mirror}
            onChange={setMirror}
            labelTooltip="Captured text stays readable."
          />
          <Switch label="3 second timer" value={timer} onChange={setTimer} />
          {torch && <Switch label="Torch" value={lit} onChange={toggleTorch} />}
        </HStack>
      )}
      {!permanent && (
        <HStack hAlign="center" vAlign="center" gap={3}>
          <Button
            label="Camera settings"
            isIconOnly
            icon={<Icon icon={Settings} />}
            aria-expanded={settings}
            onClick={() => {
              if (settings) video?.focus();
              setSettings(!settings);
            }}
          />
          {error ? (
            <Button label="Retry" variant="primary" onClick={() => setAttempt((n) => n + 1)} />
          ) : (
            <Button
              label={remaining ? 'Cancel timer' : 'Capture'}
              variant="primary"
              size="lg"
              icon={<Icon icon={Camera} />}
              isDisabled={!stream || (busy && remaining === 0)}
              onClick={() => (remaining ? setRequest(null) : shoot())}
            />
          )}
          <Text>
            {pages.length} {pages.length === 1 ? 'page' : 'pages'}
          </Text>
        </HStack>
      )}
    </section>
  );
}
