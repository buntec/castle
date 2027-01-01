import {
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';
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
import {ToggleButton} from '@astryxdesign/core/ToggleButton';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {Camera, FilePlus, Settings, Undo2, X} from 'lucide-react';
import {readStored, writeStored} from '../storage';
import {Announcement} from './Announcement';
import {CAMERA_KEY, resolutions, useCamera} from './camera';
import {inspectCapture, type Detection} from './detection';
import {cancelAutomatic, guidanceCode, Guide, stateColors} from './guidance';
import {hintCode, type HintCode} from './hints';
import {useGuidance} from './useGuidance';
import {capture, insertionLimit, type Edits, type Page} from './pages';
import {
  addCapture,
  applyToAll,
  deletePage,
  documents,
  editPage,
  movePage,
  preferredPreset,
  PRESET_KEY,
  removeDocument,
  sameTone,
  stepPage,
  toggleBoundary,
  toggleNext,
  undo,
  type Placement,
  type Review,
} from './review';
import {SaveScan, useBatch} from './SaveScan';
import {PageStrip} from './PageStrip';
import {usePhone, type usePairing} from './PairPhone';
import type {Auto, CameraState, Pause} from './link';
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

export function Scanner({
  link,
  onClose,
}: {
  link: ReturnType<typeof usePairing>;
  onClose: () => void;
}) {
  const captureSettings = useCaptureSettings();
  const [review, setReview] = useState<Review>({pages: [], history: []});
  const {pages, history, next: armed} = review;
  const groups = useMemo(() => documents(pages), [pages]);
  // One message per document of this scan saved before its last one.
  const [saved, setSaved] = useState<string[]>([]);
  const [guide, setGuide] = useState(() => new Guide());
  const [preset, setPreset] = useState(() => preferredPreset(readStored(PRESET_KEY)));
  const [editing, setEditing] = useState<string | null>(null);
  const [placement, setPlacement] = useState<Placement | null>(null);
  const [crop, setCrop] = useState<Edits['corners']>(null);
  const selectedIndex = pages.findIndex((page) => page.id === editing);
  const selected = pages[selectedIndex];
  const batch = useBatch(groups[0]?.id, () => returnTo(editing));
  const [capturing, setCapturing] = useState(false);
  const [receipt, setReceipt] = useState('');
  const [done, setDone] = useState(false);
  // While a phone stays paired, a new scan starts with the source used last.
  const {phone, select: selectPhone} = link;
  const [discard, setDiscard] = useState(false);
  // Pausing changes the capture epoch so late uploads cannot change the PDF.
  const paused = batch.open || done || discard || (selected && !placement);
  const pairing = usePhone(
    link,
    !phone || done ? 'away' : paused ? 'pause' : placement ? 'single' : 'append',
    pages,
    accept,
    // A phone that is only kept for later doesn't matter to this camera.
    () => phone && setPlacement(null),
  );
  // A shot already under way when the next document is requested still belongs
  // to the document before, or starts one if that was requested before the
  // shot. Its page can arrive seconds later from a phone.
  const [early, setEarly] = useState<{shot: number; starts: boolean}>();
  const underway = phone ? pairing.underway : capturing ? 1 : undefined;
  useEffect(() => {
    // It ended without a page, or gave way to another shot.
    setEarly((early) => (early?.shot === underway ? early : undefined));
  }, [underway]);
  // Undo would take the page before this shot. The arrival then hides the
  // loss, and nothing brings that page back. Unlike Save, wait even while
  // reconnecting, as the page can still arrive.
  const shooting = pairing.underway !== undefined;
  const canSplit = !paused && !placement && pages.length > 0 && (!phone || !!pairing.approved);
  const upcoming = saved.length + groups.length + (early?.starts ? 2 : 1);
  // Announce a cancelled request only while its document number holds.
  const [kept, setKept] = useState<Review['pages']>();
  useEffect(() => {
    if (!canSplit) setKept(undefined);
  }, [canSplit]);
  function nextDocument() {
    if (!canSplit) return;
    // During a shot, a second request takes back only the one made since.
    const during = !early && underway !== undefined;
    const next = early ? early.starts : during || !armed;
    setReview((current) => toggleNext(current, next));
    setEarly(during ? {shot: underway, starts: !!armed} : undefined);
    setKept(next ? undefined : pages);
  }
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
      early,
    );
    setEarly(undefined);
    setReceipt('');
    setReview(next);
    if (target) returnTo(page.id);
  }

  function move(id: string, next: Review) {
    if (next === review) return;
    setReview(next);
    setEditing(id);
  }

  function restore() {
    if (!history.length || shooting) return;
    const previous = undo(review, editing);
    const kept = new Set(previous.review.pages.map((page) => page.id));
    if (pages.some((page) => !kept.has(page.id))) pairing.removed(previous.review.pages);
    setReview(previous.review);
    returnTo(previous.editing);
    if (previous.previousSheet !== undefined) guide.last = previous.previousSheet;
  }

  // Native dialogs can leave focus on body when a control unmounts.
  const shortcut = useEffectEvent((event: KeyboardEvent) => {
    // This camera handles Space itself, also only with its preview focused.
    const focused = phone
      ? phoneView && (event.target === workspace.current || event.target === document.body)
      : event.target instanceof HTMLVideoElement;
    const plain =
      !event.defaultPrevented &&
      !event.ctrlKey &&
      !event.metaKey &&
      !event.altKey &&
      !event.shiftKey;
    if (focused && plain && phone && event.key === ' ') {
      event.preventDefault();
      if (!event.repeat) pairing.capture();
      return;
    }
    if (focused && plain && event.key.toLowerCase() === 'n') {
      event.preventDefault();
      if (!event.repeat) nextDocument();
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
        key={groups[0].id}
        pages={groups[0].pages}
        number={saved.length + 1}
        total={saved.length + groups.length}
        receipt={saved.at(-1)}
        batch={batch}
        onSaved={(next, message) => {
          const [{id, pages}, ...rest] = groups;
          const more = rest.length > 0;
          pairing.saved(pages);
          setReview(removeDocument(review, id));
          batch.saved(more);
          if (more) {
            setSaved([...saved, message]);
            // Back would look for a page that is gone.
            if (pages.some((page) => page.id === editing)) setEditing(null);
            return;
          }
          setSaved([]);
          setGuide(new Guide());
          setReceipt([...saved, message].join('\n'));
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
          <output style={{overflowWrap: 'anywhere', whiteSpace: 'pre-line'}}>{receipt}</output>
          <Button label="Done" variant="primary" onClick={onClose} />
        </VStack>
      </Dialog>
    );
  }

  const undoButton = (
    <Button
      label="Undo"
      aria-keyshortcuts="Control+z Meta+z"
      tooltip={history[0]?.next !== undefined ? 'Undo last capture' : 'Undo'}
      size="sm"
      isIconOnly
      icon={<Icon icon={Undo2} />}
      isDisabled={!history.length || shooting}
      onClick={restore}
    />
  );

  const starts = armed && !placement;
  const nextButton = !placement && (
    <ToggleButton
      label="Next document"
      icon={<Icon icon={FilePlus} />}
      aria-keyshortcuts="N"
      isPressed={!!armed}
      isDisabled={!canSplit}
      onPressedChange={(_, event) => {
        nextDocument();
        // After a click, leave Space and N to the camera.
        if (event.detail)
          (workspace.current?.querySelector('video') ?? workspace.current)?.focus();
      }}
    />
  );
  const group = groups.findIndex(({id}) => id === selected?.document);
  const part = groups[group];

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
              {crop ? <Text>Crop</Text> : <Button label="Back" style={{flex: 'none'}} onClick={stepBack} />}
              <output tabIndex={-1} ref={position}>
                Page {selectedIndex + 1} of {pages.length}
                {saved.length + groups.length > 1 &&
                  ` · Document ${saved.length + group + 1}, page ${part.pages.indexOf(selected) + 1} of ${part.pages.length}`}
                {phone && ` · ${pairing.editorStatus}`}
              </output>
            </>
          ) : (
            <SegmentedControl
              label="Scan source"
              size="sm"
              value={phone ? 'phone' : 'camera'}
              onChange={(source) => selectPhone(source === 'phone')}>
              <SegmentedControlItem value="camera" label="This camera" />
              <SegmentedControlItem value="phone" label="Use phone" />
            </SegmentedControl>
          )}
          {!crop && !placement && (selected || history.length > 0) && undoButton}
          <InfoTip content="Press Space in the camera preview or the paired phone panel to capture. You can also choose Capture on either device. Both use the phone’s timer when paired. Auto capture can be switched from either one. Select a thumbnail to edit. Drag the selected thumbnail or use Alt and Left or Right arrow to reorder. Press N or choose Next document to start a new document with the next page, or again to cancel. With a page open, the buttons between thumbnails split or merge documents. Save takes them one by one. Use phone pairs a camera over Tailscale. It stays paired for later scans until you choose Unpair, or reload or leave either page. The preview stays on the phone. Castle relays encrypted captures to this tab for review. Choose Save to prepare a PDF in this tab. Requesting a name sends the top 40% of the document’s first page to Castle for temporary OCR. Save as searchable PDF sends the whole PDF for temporary OCR. Files enter the store only when you confirm saving." />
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
            onMove={(step) => move(selected.id, stepPage(review, selected.id, step))}
            captureDisabled={pairing.active && !pairing.connected}
            onCapture={(where) => {
              if (!pairing.active) selectPhone(false);
              setPlacement(where);
            }}
            onDelete={() => {
              const next = deletePage(review, selected.id, guide.last);
              pairing.removed(next.pages);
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
          pairing.panel(nextButton)
        ) : (
          <Viewfinder
            guide={guide}
            captureSettings={captureSettings}
            confirming={discard}
            count={pages.length}
            single={!!placement}
            controls={nextButton}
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
              <PageStrip
                pages={pages}
                saved={saved.length}
                next={
                  starts && !selected
                    ? `${early ? 'After this page' : 'Next page'}: Doc\u00a0${upcoming}`
                    : undefined
                }
                selected={selected}
                onSelect={setEditing}
                onStep={(id, step) => move(id, stepPage(review, id, step))}
                onDrop={(id, to, document) => move(id, movePage(review, id, to, document))}
                onToggleBoundary={(id) => setReview(toggleBoundary(review, id))}
              />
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
        <VisuallyHidden as="section">
          <output aria-live="polite" aria-atomic="true">
            {starts && !selected
              ? early
                ? `Document ${upcoming} starts after this page`
                : `Next page starts document ${upcoming}`
              : canSplit && kept === pages && `Next page stays in document ${upcoming - 1}`}
          </output>
        </VisuallyHidden>
      </section>
      <AlertDialog
        isOpen={discard}
        onOpenChange={setDiscard}
        title={
          groups.length > 1
            ? `Discard ${groups.length} unsaved documents?`
            : saved.length
              ? 'Discard the unsaved pages?'
              : 'Discard all scanned pages?'
        }
        description={
          'Closing this scan permanently discards the pages and undo history in this tab.' +
          (saved.length
            ? ` ${saved.length} ${saved.length === 1 ? 'document of this scan was' : 'documents of this scan were'} already saved and stay${saved.length === 1 ? 's' : ''} in the store.`
            : '')
        }
        actionLabel="Discard"
        onAction={onClose}
      />
    </Dialog>
  );
}

const SENT = 'Captured';

export function Viewfinder({
  guide,
  captureSettings,
  confirming,
  paired,
  count,
  single,
  controls,
  onBusy,
  onCamera,
  onCapture,
}: {
  guide: Guide;
  captureSettings: ReturnType<typeof useCaptureSettings>;
  confirming: boolean;
  // A paired phone shares its Auto capture switch with the desktop.
  paired?: {auto: Auto; setAuto: (on: boolean, pause?: Pause) => void};
  count: number;
  single: boolean;
  controls?: ReactNode;
  onBusy?: (busy: boolean) => void;
  onCamera?: (state: CameraState, shoot: () => void, hint: HintCode | null) => void;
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
  const [local, setLocal] = useState(false);
  const auto = paired ? paired.auto.on : local;
  const setAuto = paired?.setAuto ?? setLocal;
  const [request, setRequest] = useState<number | Detection | null>(null);
  const remaining = typeof request === 'number' ? request : 0;
  const busy = request != null;
  // Opening Save unmounts this camera and cancels an unencoded shot.
  useLayoutEffect(() => {
    if (!busy || !onBusy) return;
    onBusy(true);
    return () => onBusy(false);
  }, [busy, onBusy]);
  const guidance = useGuidance(
    video,
    stream,
    guide,
    auto && !single,
    busy || confirming,
    (detection) => setRequest((current) => current ?? detection),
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
  const color = stateColors[state];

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
  useEffect(() => {
    if (count < previousCount.current) {
      setFeedback(['Capture undone', auto && 'Auto capture paused.'].filter(Boolean).join(' · '));
      setRequest(null);
      setLocal(false);
    }
    previousCount.current = count;
  }, [count, auto]);

  // Either end can switch Auto off. The phone can hear of that and of a new
  // manual shutter in one poll, so cancel only the detector's request.
  const previousAuto = useRef(auto);
  const pause = paired?.auto.pause;
  useEffect(() => {
    if (previousAuto.current && !auto) {
      setRequest(cancelAutomatic);
      // The others come with a message of their own.
      if (pause === 'removed' || pause === 'declined' || pause === 'cancelled')
        setFeedback('Auto capture paused.');
    }
    previousAuto.current = auto;
  }, [auto, pause]);

  const reportCapture = useEffectEvent((page: Page, detection: Detection | null) => {
    // With no outline on a manual shot we cannot recognize this sheet
    // when the detector picks it up again.
    onCapture(page, detection && {...detection, captureId: page.id});
    const pause = auto && !detection;
    if (!detection) setAuto(false, 'outline');
    const feedback = paired ? SENT : `Captured page ${count + 1}`;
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
        setAuto(false, 'failed');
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
    if (confirming) onCamera('sending', shoot, null);
    else if (error) onCamera('error', shoot, hintCode(error));
    else if (paused) onCamera('paused', shoot, null);
    else if (!stream) onCamera('starting', shoot, null);
    else if (busy) onCamera('capturing', shoot, null);
    else onCamera(failed ? 'failed' : 'ready', shoot, guidanceCode(guidance));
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
              // Light dashes on a dark line show on any table, in both themes.
              ['var(--color-on-light)', 'var(--color-on-dark)'].map((stroke, i) => (
                <rect
                  key={stroke}
                  x="4%"
                  y="4%"
                  width="92%"
                  height="92%"
                  fill="none"
                  stroke={stroke}
                  strokeOpacity={i ? 0.8 : 0.4}
                  strokeWidth={2}
                  strokeDasharray={i ? '8 8' : undefined}
                  vectorEffect="non-scaling-stroke"
                />
              ))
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
        {/* On a paired phone, the desktop's receipt says so. */}
        <Announcement text={feedback === SENT ? '' : status} immediate={!!notice} />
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
                onChange={(value, event) => {
                  setAuto(value);
                  // After a click, leave Space and N to the camera.
                  if (!event.target.matches(':focus-visible')) video?.focus();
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
        <HStack hAlign="center" vAlign="center" gap={3} wrap="wrap">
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
          {controls}
          <Text>
            {count} {paired ? 'sent' : count === 1 ? 'page' : 'pages'}
          </Text>
        </HStack>
      )}
    </section>
  );
}
