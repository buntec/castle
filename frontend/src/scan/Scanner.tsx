import {useEffect, useRef, useState} from 'react';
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
import {Camera, Settings, X} from 'lucide-react';
import {readStored, writeStored} from '../storage';
import {CAMERA_KEY, resolutions, useCamera} from './camera';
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
  captureSettings,
  confirming,
  pages,
  onChange,
}: {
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
  const [message, setMessage] = useState('');
  const [size, setSize] = useState('');
  const [remaining, setRemaining] = useState<number | null>(null);
  const busy = remaining != null;

  useEffect(() => {
    setLit(false);
    setMessage('');
    setRemaining(null);
    if (stream) video?.focus();
  }, [stream, video]);

  useEffect(() => {
    if (confirming) {
      setRemaining(null);
      return;
    }
    if (remaining == null || !stream || !video || video.srcObject !== stream) return;
    if (remaining > 0) {
      const timeout = window.setTimeout(() => setRemaining(remaining - 1), 1000);
      return () => clearTimeout(timeout);
    }
    let cancelled = false;
    capture(video)
      .then((page) => {
        if (cancelled || video.srcObject !== stream) return;
        const next = appendPage(pages, page);
        setRemaining(null);
        onChange(next);
        setMessage(`Captured page ${pages.length + 1}`);
        video.animate([{opacity: 0.35}, {opacity: 1}], 250);
        video.focus();
      })
      .catch((e: Error) => {
        if (cancelled) return;
        setRemaining(null);
        setMessage(e.message);
      });
    return () => {
      cancelled = true;
    };
  }, [confirming, remaining, video, stream, pages, onChange]);

  useEffect(() => {
    if (!message.startsWith('Captured page')) return;
    const timeout = window.setTimeout(() => setMessage(''), 1800);
    return () => clearTimeout(timeout);
  }, [message]);

  const shoot = () => {
    if (!busy && stream) setRemaining(timer ? 3 : 0);
  };
  async function toggleTorch(value: boolean) {
    if (!track) return;
    try {
      await track.applyConstraints({advanced: [{torch: value} as MediaTrackConstraintSet]});
      if (track.readyState !== 'live') return;
      const actual = (track.getSettings() as {torch?: boolean}).torch ?? value;
      setLit(actual);
      setMessage(actual === value ? '' : 'Torch setting was unavailable.');
    } catch {
      setMessage('Torch unavailable. Retry with another camera.');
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
      <video
        muted
        playsInline
        ref={setVideo}
        tabIndex={0}
        aria-label="Camera preview"
        onResize={(e) => setSize(`${e.currentTarget.videoWidth} × ${e.currentTarget.videoHeight}`)}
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
          transform: mirror ? 'scaleX(-1)' : undefined,
        }}
      />
      <output style={{textAlign: 'center'}}>
        {error ??
          (paused
            ? 'Camera paused while the tab was hidden.'
            : !stream
              ? 'Starting camera…'
              : busy
                ? remaining || 'Capturing…'
                : message || size)}
      </output>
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
              isDisabled={!stream || remaining === 0}
              onClick={() => (remaining ? setRemaining(null) : shoot())}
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
