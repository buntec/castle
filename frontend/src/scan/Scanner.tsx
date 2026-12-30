import {useEffect, useEffectEvent, useLayoutEffect, useRef, useState} from 'react';
import {flushSync} from 'react-dom';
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
import {Camera, Settings, Undo2, X} from 'lucide-react';
import {readStored, writeStored} from '../storage';
import {CAMERA_KEY, resolutions, useCamera} from './camera';
import {inspectCapture, type Detection} from './detection';
import {announceStatus, cancelAutomatic, Guide} from './guidance';
import {useGuidance} from './useGuidance';
import {capture, insertionLimit, type Edits, type Page} from './pages';
import {
  addCapture,
  applyToAll,
  deletePage,
  editPage,
  movePage,
  preferredPreset,
  PRESET_KEY,
  sameTone,
  undo,
  type Placement,
  type Review,
} from './review';
import {SaveScan, useBatch} from './SaveScan';
import {PageStrip} from './PageStrip';
import {usePhone} from './PairPhone';
import type {CameraState} from './link';
import {PageEditor} from './PageEditor';

// Keep capture choices for this scan across editor visits. The stream,
// torch and any pending countdown still end with the viewfinder.
export function useCaptureSettings(phone = false) {
  const [mobile] = useState(() => phone || matchMedia('(pointer: coarse)').matches);
  const [device, setDevice] = useState(() => (mobile ? '' : (readStored(CAMERA_KEY) ?? '')));
  const [resolution, setResolution] = useState(resolutions[0]);
  const [mirror, setMirror] = useState(false);
  const [timer, setTimer] = useState(false);
  return {mobile, device, setDevice, resolution, setResolution, mirror, setMirror, timer, setTimer};
}

export default function Scanner({onClose}: {onClose: () => void}) {
  const captureSettings = useCaptureSettings();
  const [review, setReview] = useState<Review>({pages: [], history: []});
  const {pages, history} = review;
  const [guide, setGuide] = useState(() => new Guide());
  const [preset, setPreset] = useState(() => preferredPreset(readStored(PRESET_KEY)));
  const [editing, setEditing] = useState<string | null>(null);
  const [placement, setPlacement] = useState<Placement | null>(null);
  const [crop, setCrop] = useState<Edits['corners']>(null);
  const selectedIndex = pages.findIndex((page) => page.id === editing);
  const selected = pages[selectedIndex];
  const batch = useBatch(() => returnTo(editing));
  const [capturing, setCapturing] = useState(false);
  const [receipt, setReceipt] = useState('');
  const [done, setDone] = useState(false);
  const [phone, setPhone] = useState(false);
  const [discard, setDiscard] = useState(false);
  // Pausing changes the capture epoch so late uploads cannot change the PDF.
  const paused = batch.open || done || discard || (selected && !placement);
  const pairing = usePhone(
    phone,
    paused ? 'pause' : placement ? 'single' : 'append',
    pages,
    accept,
    () => setPlacement(null),
  );
  const unsaved = pages.length > 0 || history.length > 0;
  const close = () => {
    if (!unsaved) return onClose();
    // The discard dialog restores its opener after the closing animation.
    if (phoneView) workspace.current?.focus();
    setDiscard(true);
  };
  useEffect(() => {
    if (!unsaved) return;
    const warn = (event: BeforeUnloadEvent) => event.preventDefault();
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [unsaved]);

  // A completed navigation may freeze this tab in the back/forward cache.
  // Unmount immediately so going back cannot restore discarded captures.
  useEffect(() => {
    const leave = () => flushSync(onClose);
    window.addEventListener('pagehide', leave);
    return () => window.removeEventListener('pagehide', leave);
  }, [onClose]);

  // A keyed editor or one-shot viewfinder can take the focused control
  // with it. Return to the page position, or the camera if review ended.
  const position = useRef<HTMLOutputElement>(null);
  const workspace = useRef<HTMLElement>(null);
  const refocus = useRef(false);
  const phoneView = phone && pairing.approved && !paused;
  // Returning from Save mounts a new dialog. Wait for its showModal()
  // effect so native initial focus cannot move back to the source selector.
  useEffect(() => {
    if (phoneView) workspace.current?.focus();
  }, [phoneView, placement]);
  useLayoutEffect(() => {
    if (!refocus.current || !workspace.current) return;
    refocus.current = false;
    const root = workspace.current;
    (position.current ?? root.querySelector('video') ?? root).focus();
  });

  function returnTo(id: string | null) {
    refocus.current = true;
    setPlacement(null);
    setCrop(null);
    setEditing(id);
  }

  function stepBack() {
    if (crop || placement) returnTo(editing);
    else if (editing) returnTo(null);
    else close();
  }

  function accept(page: Page) {
    const target = selected && placement ? {id: selected.id, placement} : null;
    const next = addCapture(
      review,
      {...page, edits: {...page.edits, preset}},
      target,
      phone ? undefined : guide.last,
    );
    setReceipt('');
    setReview(next);
    if (target) returnTo(page.id);
  }

  function move(id: string, to: number) {
    const next = movePage(review, id, to);
    if (next === review) return;
    setReview(next);
    setEditing(id);
  }

  function restore() {
    if (!history.length) return;
    const previous = undo(review, editing);
    setReview(previous.review);
    returnTo(previous.editing);
    if (previous.previousSheet !== undefined) guide.last = previous.previousSheet;
  }

  // Native dialogs can leave focus on body when a control unmounts.
  const shortcut = useEffectEvent((event: KeyboardEvent) => {
    if (
      phoneView &&
      event.key === ' ' &&
      !event.defaultPrevented &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.altKey &&
      !event.shiftKey &&
      (event.target === workspace.current || event.target === document.body)
    ) {
      event.preventDefault();
      if (!event.repeat) pairing.capture();
      return;
    }
    if (
      !event.defaultPrevented &&
      !batch.open &&
      !done &&
      !placement &&
      !crop &&
      !discard &&
      (event.ctrlKey || event.metaKey) &&
      !event.shiftKey &&
      event.key.toLowerCase() === 'z'
    ) {
      event.preventDefault();
      restore();
    }
  });
  useEffect(() => {
    document.addEventListener('keydown', shortcut);
    return () => document.removeEventListener('keydown', shortcut);
  }, []);

  if (batch.open) {
    return (
      <SaveScan
        pages={pages}
        batch={batch}
        onSaved={(next, message) => {
          if (next) pairing.saved(pages);
          else setPhone(false);
          setReview({pages: [], history: []});
          setGuide(new Guide());
          setReceipt(message);
          setDone(!next);
          if (next) returnTo(null);
        }}
      />
    );
  }
  if (done) {
    return (
      <Dialog isOpen aria-label="Scan saved" onOpenChange={(open) => !open && onClose()}>
        <VStack gap={3}>
          <output style={{overflowWrap: 'anywhere'}}>{receipt}</output>
          <Button label="Done" variant="primary" onClick={onClose} />
        </VStack>
      </Dialog>
    );
  }

  const undoButton = (
    <Button
      label="Undo"
      aria-keyshortcuts="Control+z Meta+z"
      tooltip={history[0]?.focus === null ? 'Undo last capture' : 'Undo'}
      size="sm"
      isIconOnly
      icon={<Icon icon={Undo2} />}
      isDisabled={!history.length}
      onClick={restore}
    />
  );

  return (
    <Dialog
      isOpen
      aria-label="Scan"
      variant="fullscreen"
      padding={0}
      onOpenChange={(open) => !open && stepBack()}>
      <section
        ref={workspace}
        tabIndex={-1}
        style={{
          height: '100dvh',
          display: 'grid',
          gridTemplateRows: 'auto minmax(0, 1fr) auto',
          gridTemplateColumns: 'minmax(0, 1fr)',
          padding: 'var(--spacing-3)',
          gap: 'var(--spacing-2)',
        }}>
        <HStack vAlign="center" gap={1} hAlign="between">
          {placement ? (
            <>
              <Button label="Cancel" onClick={stepBack} />
              <Text>
                {placement === 'retake' ? 'Retake' : 'Insert ' + placement} page {selectedIndex + 1}
              </Text>
            </>
          ) : selected ? (
            <>
              {crop ? <Text>Crop</Text> : <Button label="Back" onClick={stepBack} />}
              <output tabIndex={-1} ref={position}>
                Page {selectedIndex + 1} of {pages.length}
                {phone && ` · ${pairing.editorStatus}`}
              </output>
            </>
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
          {!crop && !placement && (selected || history.length > 0) && undoButton}
          <InfoTip content="Press Space in the camera preview or the paired phone panel to capture. You can also choose Capture on either device. Both use the phone’s timer when paired. Select a thumbnail to edit. Drag the selected thumbnail or use Alt and Left or Right arrow to reorder. Use phone pairs a camera over Tailscale for this scan. The preview stays on the phone. Castle relays encrypted captures to this tab for review. Choose Save to prepare a PDF in this tab. Requesting a name sends the top 40% of the first reviewed page to Castle for temporary OCR. Save as searchable PDF sends the whole PDF for temporary OCR. Files enter the store only when you confirm saving." />
          <Button
            label="Close scan"
            size="sm"
            isIconOnly
            icon={<Icon icon={X} />}
            variant="ghost"
            onClick={close}
          />
        </HStack>
        {selected && !placement ? (
          <PageEditor
            key={selected.id}
            page={selected}
            crop={crop}
            setCrop={(corners) => {
              if (corners) setCrop(corners);
              else returnTo(editing);
            }}
            index={selectedIndex}
            insertionLimit={insertionLimit(pages)}
            count={pages.length}
            onMove={(to) => move(selected.id, to)}
            captureDisabled={pairing.active && !pairing.connected}
            onCapture={(where) => {
              if (!pairing.active) setPhone(false);
              setPlacement(where);
            }}
            onDelete={() => {
              const next = deletePage(review, selected.id, guide.last);
              setReview(next);
              returnTo((next.pages[selectedIndex] ?? next.pages.at(-1))?.id ?? null);
              if (guide.last?.captureId === selected.id) guide.last = null;
            }}
            onPreset={(value) => {
              setPreset(value);
              writeStored(PRESET_KEY, value);
            }}
            onChange={(edits, group) => {
              setReview((current) => editPage(current, selected, edits, group));
            }}
            allMatch={pages.every((page) => sameTone(page.edits, selected.edits))}
            onApply={() => setReview(applyToAll(review, selected))}
          />
        ) : phone ? (
          pairing.panel
        ) : (
          <Viewfinder
            guide={guide}
            captureSettings={captureSettings}
            confirming={discard}
            count={pages.length}
            single={!!placement}
            onBusy={setCapturing}
            onCapture={(page, sheet) => {
              accept(page);
              guide.last = sheet;
            }}
          />
        )}
        {!crop &&
          !placement &&
          (pages.length > 0 ? (
            <section
              style={{
                display: 'grid',
                gridTemplateColumns: 'minmax(0, 1fr) auto',
                alignItems: 'center',
                gap: 'var(--spacing-2)',
              }}>
              <PageStrip pages={pages} selected={selected} onSelect={setEditing} onMove={move} />
              <Button
                label="Save"
                variant="primary"
                isDisabled={capturing || pairing.busy}
                onClick={batch.show}
              />
            </section>
          ) : receipt ? (
            <output style={{overflowWrap: 'anywhere', maxHeight: '20dvh', overflow: 'auto'}}>
              {receipt}
            </output>
          ) : (
            history.length > 0 && (
              <HStack vAlign="center" hAlign="center" gap={2}>
                <Text>All pages deleted</Text>
              </HStack>
            )
          ))}
      </section>
      <AlertDialog
        isOpen={discard}
        onOpenChange={setDiscard}
        title="Discard all scanned pages?"
        description="Closing this scan permanently discards the pages and undo history in this tab."
        actionLabel="Discard"
        onAction={onClose}
      />
    </Dialog>
  );
}

export function Viewfinder({
  guide,
  captureSettings,
  confirming,
  paired = false,
  pause = 0,
  count,
  single,
  onBusy,
  onCamera,
  onCapture,
}: {
  guide: Guide;
  captureSettings: ReturnType<typeof useCaptureSettings>;
  confirming: boolean;
  paired?: boolean;
  pause?: number;
  count: number;
  single: boolean;
  onBusy?: (busy: boolean) => void;
  onCamera?: (state: CameraState, shoot: () => void) => void;
  onCapture: (page: Page, sheet: Guide['last']) => void;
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
  const [failed, setFailed] = useState(false);
  const [size, setSize] = useState({width: 0, height: 0});
  const [auto, setAuto] = useState(false);
  const [request, setRequest] = useState<number | Detection | null>(null);
  const remaining = typeof request === 'number' ? request : 0;
  const busy = request != null;
  // Opening Save unmounts this camera and cancels an unencoded shot.
  useLayoutEffect(() => {
    if (!busy || !onBusy) return;
    onBusy(true);
    return () => onBusy(false);
  }, [busy, onBusy]);
  const guidance = useGuidance(video, stream, guide, auto, busy || confirming, (detection) =>
    setRequest((current) => current ?? detection),
  );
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
    setFailed(false);
    setRequest(null);
    if (stream) video?.focus();
  }, [stream, video]);

  // Undo in the camera can remove the shot still named in the status.
  const previousCount = useRef(count);
  const previousPause = useRef(pause);
  useEffect(() => {
    if (count < previousCount.current || pause !== previousPause.current) {
      const message = count < previousCount.current ? 'Capture undone' : '';
      setFeedback([message, auto && 'Auto capture paused.'].filter(Boolean).join(' · '));
      // The phone can receive Undo and a new manual shutter in one poll.
      setRequest(count < previousCount.current ? null : cancelAutomatic);
      setAuto(false);
    }
    previousCount.current = count;
    previousPause.current = pause;
  }, [count, auto, pause]);

  const reportCapture = useEffectEvent((page: Page, detection: Detection | null) => {
    // With no outline on a manual shot we cannot recognize this sheet
    // when the detector picks it up again.
    onCapture(page, detection && {...detection, captureId: page.id});
    const pause = auto && !detection;
    if (pause) setAuto(false);
    const feedback = paired ? 'Captured' : `Captured page ${count + 1}`;
    setFeedback(feedback + (pause ? ' · No outline. Auto capture paused.' : ''));
  });

  useEffect(() => {
    if (confirming) {
      setRequest(null);
      return;
    }
    if (request == null || !stream || !video || video.srcObject !== stream) return;
    setWarning('');
    setFailed(false);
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
        reportCapture(page, detected);
        video.animate([{opacity: 0.35}, {opacity: 1}], 250);
        if (!automatic) video.focus();
      })
      .catch((e: Error) => {
        if (cancelled) return;
        setRequest(null);
        setAuto(false);
        setWarning(e.message);
        setFailed(true);
      });
    return () => {
      cancelled = true;
    };
  }, [confirming, remaining, request, video, stream, guide]);

  useEffect(() => {
    if (!feedback) return;
    const timeout = window.setTimeout(() => setFeedback(''), 1800);
    return () => clearTimeout(timeout);
  }, [feedback]);

  const shoot = () => {
    if (!confirming && !busy && stream && video?.srcObject === stream && !document.hidden)
      setRequest((current) => current ?? (timer ? 3 : 0));
  };
  useLayoutEffect(() => {
    if (!onCamera) return;
    if (confirming) onCamera('sending', shoot);
    else if (error) onCamera('error', shoot);
    else if (paused) onCamera('paused', shoot);
    else if (!stream) onCamera('starting', shoot);
    else if (busy) onCamera('capturing', shoot);
    else onCamera(failed ? 'failed' : 'ready', shoot);
  });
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
            {!single && (
              <Switch
                label="Auto capture"
                value={auto}
                onChange={(value) => {
                  setAuto(value);
                  if (!value) setRequest(cancelAutomatic);
                }}
                labelTooltip="Turn on for continuous capture once steady. Turn off to pause. Remove each page before showing the next. The timer applies only to manual shots. For sharper text, move closer or raise the resolution."
              />
            )}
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
              isDisabled={confirming || !stream || (busy && remaining === 0)}
              onClick={() => (remaining ? setRequest(null) : shoot())}
            />
          )}
          <Text>
            {count} {paired ? 'sent' : count === 1 ? 'page' : 'pages'}
          </Text>
        </HStack>
      )}
    </section>
  );
}
