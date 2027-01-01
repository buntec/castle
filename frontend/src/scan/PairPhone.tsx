import {useEffect, useLayoutEffect, useEffectEvent, useRef, useState, type ReactNode} from 'react';
import {flushSync} from 'react-dom';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Switch} from '@astryxdesign/core/Switch';
import {Text} from '@astryxdesign/core/Text';
import {Circle} from 'lucide-react';
import {qrPath} from '../tailnet';
import {Announcement} from './Announcement';
import {hintColors} from './guidance';
import {hints, type HintCode} from './hints';
import {LastCapture} from './LastCapture';
import type {Page} from './pages';
import {
  AutoSwitch,
  DESKTOP,
  Ended,
  request,
  unpairDesktop,
  watch,
  type Auto,
  type CameraReport,
  type CaptureRequest,
  type Intent,
  type Mode,
  type Pause,
  Receiver,
  movedOn,
  nextRead,
  nextShot,
  shotUnderway,
  type Status,
} from './link';
import {lastReceived} from './review';
import {Cues, useSounds, type Outcome} from './sound';
import {newSecret, scanKey, receivedPage, unseal} from './transfer';

type State = Status & {
  challenge: string | null;
  pending: number | null;
  camera: CameraReport | null;
  capture: number | null;
  clock: number;
  auto: Auto;
  hint: HintCode | null;
};
type Pairing = {
  qr?: ReturnType<typeof qrPath>;
  state?: State;
  until?: number;
  message?: string;
  missed?: string;
  result?: string;
  removed?: number;
  shot?: boolean; // The phone started a shot since its last other change.
  retrying?: number; // The page whose last read failed.
  // Space pressed after a page arrived, but before the phone knows. Counts as
  // a shot from then on. The deadline on the relay's clock and on ours.
  queued?: {expires: number; until: number};
  auto?: Auto;
  receipt?: Receiver['receipt'];
  last?: Receiver['last'];
};

// What the open scanner does for the link.
type Scan = {
  accept: (page: Page) => void;
  lost: () => void;
  forget?: number;
  cue: (outcome?: Outcome) => void;
};

const AWAY_MS = 30000;
const RETRYING = 'Retrying page transfer…';
const PAUSED: Record<Pause, string> = {
  removed: 'Page removed',
  declined: 'Page declined',
  cancelled: 'Capture cancelled',
  outline: 'No outline found',
  failed: 'Capture failed',
};

function Remaining({until}: {until: number}) {
  const [seconds, setSeconds] = useState(0);
  useLayoutEffect(() => {
    const tick = () => setSeconds(Math.max(0, Math.round((until - performance.now()) / 1000)));
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [until]);
  return (
    <Text color="secondary">
      {Math.floor(seconds / 60)}:{String(seconds % 60).padStart(2, '0')} left
    </Text>
  );
}

function status({message, qr, state, retrying, queued}: Pairing, mode: Mode) {
  if (message) return message;
  if (qr) return 'Scan with a phone on your tailnet';
  if (!state?.challenge) return 'Starting pairing…';
  if (!state.connected)
    return state.approved
      ? 'Phone not responding · Unlock it and open its scanner tab'
      : 'Phone disconnected · Reconnecting…';
  if (!state.approved) return 'Approve only if this matches the phone';
  if (queued) return 'Requesting capture…';
  if (state.pending) return state.pending === retrying ? RETRYING : 'Receiving page…';
  if (state.capture) return 'Requesting capture…';
  switch (state.camera?.state) {
    case 'ready':
      return mode === 'single' ? 'Ready for one shot' : 'Phone connected';
    case 'paused':
      return 'Camera paused · Bring the phone tab to the foreground';
    case 'error':
      return 'Camera unavailable · Check the phone';
    case 'capturing':
      return 'Capturing on phone…';
    case 'sending':
      return 'Phone sending page…';
    case 'retrying':
      return RETRYING;
    case 'failed':
      return 'Capture failed · Check the phone and try again';
    default:
      return 'Starting phone camera…';
  }
}

// After a click on a switch, leave Space to the shutter.
function releaseFocus(target: HTMLElement) {
  if (!target.matches(':focus-visible')) target.blur();
}

async function invite() {
  const secret = newSecret();
  const key = await scanKey(secret);
  const res = await request(DESKTOP, {action: 'open'}, AbortSignal.timeout(6000));
  const {owner, invite, url} = await res.json();
  return {owner, key, qr: qrPath(`${url}/scanner#${invite}.${secret}`)};
}

// The link to a phone. It outlives each scan, so call this where the scanner
// can close. `usePhone` connects an open scanner to it.
export function usePairing(open: boolean) {
  const [pair, setPair] = useState<Pairing>({});
  // Each number is a link of its own. Zero is none.
  const [attempt, restart] = useState(0);
  const [phone, setPhone] = useState(false); // The source used last.
  const approve = useRef<string | null>(null);
  const approved = useRef(false);
  // `round` is the epoch in which the last scan ended. Every poll carries it, as
  // the one that says so can get lost.
  const current = useRef<Intent & {round: number}>({epoch: 0, round: 0, mode: 'away'});
  const sequence = useRef(0);
  const requested = useRef<CaptureRequest | undefined>(undefined);
  const clockOffset = useRef(0);
  const receiver = useRef<Receiver | null>(null);
  const link = useRef<ReturnType<typeof watch> | null>(null);
  const auto = useRef(new AutoSwitch());
  const cues = useRef(new Cues());
  const scan = useRef<Scan | null>(null);
  const live = attempt > 0 && (!!pair.state || !!pair.qr || !pair.message);
  // Pairing ended. That also loses a press still waiting for the phone.
  const cueEnd = useEffectEvent(() =>
    scan.current?.cue(cues.current.ended() ?? (pair.queued && 'failed')),
  );
  // In order of arrival, across documents and links.
  const [received, setReceived] = useState<string[]>([]);

  function stop(message?: string) {
    restart(0);
    setPair({message});
  }

  function select(on: boolean) {
    setPhone(on);
    if (on && !live) restart((n) => n + 1);
  }

  // Each change of intent cancels captures, even if the phone misses a
  // short pause or a JPEG finishes decoding after Cancel.
  function enter(mode: Mode) {
    receiver.current?.cancel();
    cues.current.cancel();
    requested.current = undefined;
    const epoch = current.current.epoch + 1;
    const round = mode === 'away' ? epoch : current.current.round;
    current.current = {mode, epoch, round};
    // The next scan must not take the sheet in view by itself.
    auto.current.enter(round);
    setPair((prev) => ({
      ...prev,
      auto: auto.current.state,
      queued: undefined,
      missed: undefined,
      result: undefined,
      removed: undefined,
      shot: undefined,
      state: prev.state && {...prev.state, camera: null, capture: null},
    }));
    // Only an approved phone waits for the next scan.
    if (mode === 'away' && !approved.current) stop();
  }

  useLayoutEffect(() => {
    if (open) return;
    enter('away');
    receiver.current?.leave();
    setReceived([]);
    setPair(({state, message, receipt, auto}) => ({state, message, receipt, auto}));
    void link.current?.refresh();
  }, [open]);

  const paired = !!pair.state?.approved;
  useLayoutEffect(() => {
    if (!open && !paired) setPhone(false);
  }, [open, paired]);

  // Going back could otherwise restore this page from the browser's cache,
  // with a pairing that the phone has lost.
  useEffect(() => {
    const leave = () => flushSync(() => stop());
    window.addEventListener('pagehide', leave);
    return () => window.removeEventListener('pagehide', leave);
  }, []);

  useLayoutEffect(() => {
    if (!attempt) return;
    setPair({});
    approve.current = null;
    requested.current = undefined;
    const inbox = new Receiver();
    receiver.current = inbox;
    const shared = new AutoSwitch();
    shared.enter(current.current.round);
    auto.current = shared;
    cues.current = new Cues();
    let closed = false;
    let owner: string;
    let status: ReturnType<typeof watch> | undefined;
    function close() {
      closed = true;
      approved.current = false;
      status?.stop();
      if (link.current === status) link.current = null;
      inbox.cancel();
      if (receiver.current === inbox) receiver.current = null;
      if (owner) {
        unpairDesktop(owner);
        owner = '';
      }
    }
    function end(message: string) {
      cueEnd();
      close();
      scan.current?.lost();
      setPair({message});
    }
    async function start() {
      const {owner: id, qr, key} = await invite();
      owner = id;
      if (closed) return close();
      setPair({qr});
      function receive(seq: number, epoch: number) {
        void inbox
          .receive(
            seq,
            async (signal) => {
              const frame = await request(DESKTOP, {action: 'read', owner, epoch, seq}, signal);
              const data = await frame.arrayBuffer();
              try {
                return await receivedPage(await unseal(data, key, epoch, seq));
              } catch {
                return null;
              }
            },
            // Cancelled once the scanner closes.
            (page) => scan.current!.accept(page),
          )
          .then((result) => {
            if (!closed && result) {
              const {receipt, last} = inbox;
              const retrying = receipt?.seq !== seq;
              scan.current?.cue(cues.current.transfer(seq, receipt));
              if (retrying) {
                status?.retryTransfer(
                  () => current.current.epoch === epoch && (inbox.receipt?.seq ?? 0) < seq,
                );
              } else if (receipt?.accepted && last) {
                setReceived((prev) => [...prev, last.id]);
              }
              // The page is still in view. Goes out with the receipt.
              if (!retrying && !receipt.accepted) shared.set(false, 'declined');
              setPair((prev) => ({
                ...prev,
                auto: shared.state,
                missed: undefined,
                removed: undefined,
                result: retrying ? undefined : result,
                retrying: retrying ? seq : undefined,
                receipt,
                last,
              }));
            }
          });
      }
      // One missed status response is recoverable. Keep the same target
      // through the relay's six-second reconnect window.
      let lastStatus = performance.now();
      let poll = 0;
      status = watch<State>(
        async (signal, seen) => {
          const intent = current.current;
          const {changes} = shared;
          const asked = performance.now();
          const res = await request(
            DESKTOP,
            {
              action: 'poll',
              owner,
              poll: ++poll,
              seen,
              ...intent,
              approve: approve.current,
              capture: requested.current,
              receipt: inbox.receipt,
              forget: scan.current?.forget ?? inbox.discarded,
              auto: changes,
            },
            signal,
          );
          const state: State = await res.json();
          signal.throwIfAborted();
          approved.current = state.approved;
          shared.receive(state, changes, asked);
          lastStatus = performance.now();
          clockOffset.current = state.clock - lastStatus;
          const command = requested.current;
          let missed: string | undefined;
          if (command && !state.capture) {
            requested.current = undefined;
            if (!state.pending) {
              if (state.camera?.version === command.version)
                missed = 'Capture request expired. Try again.';
              else if (state.camera?.state === 'starting' || state.camera?.state === 'ready')
                missed = 'Capture interrupted. Try again.';
            }
          }
          scan.current?.cue(cues.current.status(state, (inbox.receipt?.seq ?? 0) + 1, !!missed));
          const until = state.seconds === null ? undefined : lastStatus + state.seconds * 1000;
          if (state.challenge && !state.connected) scan.current?.lost();
          setPair((prev) => ({
            ...prev,
            ...(movedOn(prev.state, state) && {
              result: undefined,
              removed: undefined,
              missed: undefined,
              shot: state.connected && state.camera?.state === 'capturing',
            }),
            auto: shared.state,
            message: undefined,
            ...(missed && {missed}),
            qr: state.challenge ? undefined : prev.qr,
            state,
            // The relay rounds down to seconds. Keep the clock ticking on
            // the same beat.
            until: until && prev.until && Math.abs(prev.until - until) < 1000 ? prev.until : until,
          }));
          const seq = nextRead(state, intent, current.current, inbox.receipt);
          if (seq) receive(seq, intent.epoch);
          return state;
        },
        () => {
          if (performance.now() - lastStatus >= 6000) {
            scan.current?.lost();
            scan.current?.cue(cues.current.ended());
          }
          setPair((prev) => ({
            ...prev,
            ...(prev.state?.connected && {
              result: undefined,
              removed: undefined,
              missed: undefined,
              shot: undefined,
            }),
            state: prev.state && {...prev.state, connected: false},
            message: 'Reconnecting…',
          }));
        },
        end,
        () => (current.current.mode === 'away' ? AWAY_MS : 0),
      );
      link.current = status;
    }
    void start().catch((error) => {
      if (!closed)
        end(
          error instanceof Ended ? error.message : 'Could not start pairing. Check the connection.',
        );
    });
    return close;
  }, [attempt]);

  return {
    pair,
    setPair,
    phone,
    select,
    live,
    paired,
    started: attempt > 0,
    enter,
    stop,
    received,
    approve,
    sequence,
    requested,
    clockOffset,
    receiver,
    link,
    auto,
    cues,
    scan,
  };
}

export function usePhone(
  pairing: ReturnType<typeof usePairing>,
  mode: Mode,
  pages: Page[],
  onPage: (page: Page) => void,
  onLost: () => void,
) {
  const {pair, setPair, phone, live, select, stop, received} = pairing;
  const {approve, sequence, requested, clockOffset, receiver, link, auto, cues, scan} = pairing;
  const said = useRef(new Set<string>()); // Across visits to review and Save.
  const sounds = useSounds(mode !== 'away' && pairing.started);
  const {last, receipt} = pair;
  const forget = last && !pages.some((page) => page.id === last.id) ? last.seq : undefined;
  useLayoutEffect(() => {
    scan.current = {accept: onPage, lost: onLost, forget, cue: sounds.play};
  });
  useLayoutEffect(
    () => () => {
      scan.current = null;
    },
    [scan],
  );

  function saved(pages: Page[]) {
    const inbox = receiver.current;
    if (!inbox) return;
    inbox.saved(pages);
    const {last} = inbox;
    setPair((prev) => ({...prev, last, result: undefined}));
  }

  function setAuto(on: boolean) {
    auto.current.set(on);
    setPair((prev) => ({...prev, auto: auto.current.state}));
    void link.current?.refresh();
  }

  // Call when Undo or Delete leaves only these pages. Shows the removal and
  // the pause as one change.
  function removed(left: Page[]) {
    if (!pair.state?.approved) return;
    auto.current.set(false, 'removed');
    const gone = last && !left.some((page) => page.id === last.id) ? last.seq : undefined;
    setPair((prev) => ({
      ...prev,
      auto: auto.current.state,
      removed: gone,
      missed: gone === undefined ? prev.missed : undefined,
    }));
    void link.current?.refresh();
  }

  useLayoutEffect(() => pairing.enter(mode), [mode]);

  // Mention a removal once, not again on each return from review.
  useLayoutEffect(() => {
    setPair((prev) => ({
      ...prev,
      removed: forget,
      missed: forget === undefined ? prev.missed : undefined,
    }));
  }, [forget]);

  // Send the receipt after React has committed the page and any resulting
  // mode change together. Otherwise it can look removed for one poll.
  useLayoutEffect(() => {
    void link.current?.refresh();
  }, [mode, receipt, forget]);

  const {state, qr} = pair;
  const autoOn = !!pair.auto?.on;
  const connected = phone && !!state?.connected && state.approved;
  const {queued} = pair;
  const moving =
    connected &&
    (!!state.capture ||
      !!state.pending ||
      state.camera?.state === 'capturing' ||
      state.camera?.state === 'sending' ||
      state.camera?.state === 'retrying');
  const busy = moving || (connected && !!queued);
  const ready =
    connected &&
    !state.pending &&
    !state.capture &&
    (state.camera?.state === 'ready' || state.camera?.state === 'failed');
  const shot = phone && state ? shotUnderway(state, receipt) : undefined;
  function capture() {
    if (!connected || !state.camera || requested.current || queued || mode === 'pause') return;
    // Estimate relay time from the last reply. Transit time only shortens
    // the four-second delivery window, including on a delayed first poll.
    const now = performance.now();
    const expires = Math.floor(now + clockOffset.current) + 4000;
    if (ready) send(state.camera, expires);
    // The page is here, but the phone has yet to hear of it. The sound has
    // just asked for the next sheet, so don't lose the press.
    else if (moving && shot === undefined)
      setPair((prev) => ({...prev, queued: {expires, until: now + 4000}}));
  }
  function send({version}: CameraReport, expires: number) {
    const command = {id: ++sequence.current, version, expires};
    requested.current = command;
    cues.current.requested();
    setPair((prev) => ({
      ...prev,
      state: prev.state && {...prev.state, capture: command.id},
      queued: undefined,
      missed: undefined,
      removed: undefined,
      result: undefined,
    }));
    void link.current?.refresh();
  }

  useEffect(() => {
    if (!queued) return;
    function miss(missed: string) {
      sounds.play('failed');
      setPair((prev) => ({...prev, queued: undefined, missed}));
    }
    const camera = state?.camera;
    // Auto capture was faster.
    if (shot !== undefined) return setPair((prev) => ({...prev, queued: undefined}));
    if (camera?.state === 'paused' || camera?.state === 'error')
      return miss('Capture interrupted. Try again.');
    // The sheet can change after the deadline, so never take it late.
    const left = queued.until - performance.now();
    const expired = 'Capture request expired. Try again.';
    if (left <= 0) return miss(expired);
    if (ready && camera) return send(camera, queued.expires);
    const timer = setTimeout(() => miss(expired), left);
    return () => clearTimeout(timer);
  });

  const text = status(pair, mode);
  const result =
    pair.missed ??
    (pair.removed !== undefined ? `Removed capture ${pair.removed}` : pair.result);
  // Announce each outcome once. Skip the steps of a shot that goes well or is
  // cancelled on the phone. A problem with the phone takes precedence over
  // the last result, but not over a missed attempt to try again.
  const idle = connected && state.camera?.state === 'ready';
  const reason = !autoOn && pair.auto?.pause;
  const paused = reason ? `Auto capture paused · ${PAUSED[reason]}` : undefined;
  const outcomes = [result, paused].filter((text) => text !== undefined);
  const settled = connected && !busy && (idle || !!pair.missed);
  // Live guidance, or what is wrong with the camera. During a shot, the
  // phone has none.
  const usable = idle || state?.camera?.state === 'failed' || state?.camera?.state === 'error';
  const code = connected && !busy && usable && state.hint ? state.hint : undefined;
  const hint = code && hints[code];
  const quiet = (busy && text !== RETRYING) || (idle && !!pair.shot);
  // The QR code and the matching code need the space for themselves.
  const shown = state?.approved || (!state && !qr) ? lastReceived(received, pages) : undefined;
  const position = shown && `page ${pages.indexOf(shown) + 1}`;

  const panel = (controls: ReactNode) => (
    <section
      style={{
        display: 'grid',
        gridTemplateRows: shown ? 'minmax(0, 1fr) auto' : undefined,
        gridTemplateColumns: 'minmax(0, 1fr)',
        gap: 'var(--spacing-2)',
        overflow: 'auto',
        alignContent: shown ? undefined : 'center',
      }}>
      {shown && <LastCapture key={shown.id} page={shown} label={`Last capture, ${position}`} />}
      <VStack hAlign="center" gap={shown ? 2 : 3}>
        {qr && (
          <svg
            width={272}
            height={272}
            style={{maxWidth: '100%'}}
            viewBox={`-2 -2 ${qr.size + 4} ${qr.size + 4}`}
            role="img"
            aria-label="Scan to request phone camera access for this scan"
            shapeRendering="crispEdges">
            <rect x={-2} y={-2} width={qr.size + 4} height={qr.size + 4} fill="white" />
            <path d={qr.path} fill="black" />
          </svg>
        )}
        <HStack gap={3} wrap="wrap" hAlign="center">
          <output aria-hidden="true">{text}</output>
          {result && <output aria-hidden="true">{result}</output>}
          {connected && mode === 'append' && paused && (
            <output aria-hidden="true">{paused}</output>
          )}
        </HStack>
        {/* A line of its own, kept during shots, so changes move nothing else.
            Wide enough for the longest hint, so the dot stays in place too. */}
        {state?.approved && (
          <HStack
            gap={2}
            hAlign="start"
            vAlign="center"
            style={{
              width: 'min(100%, 32em)',
              minHeight: 'var(--spacing-6)',
              color: code && hintColors[code],
            }}>
            {hint && (
              <>
                <Icon icon={Circle} size="md" fill="currentColor" />
                <output aria-hidden="true">{hint}</output>
              </>
            )}
          </HStack>
        )}
        <Announcement
          text={quiet ? '' : text}
          immediate={quiet}
          outcomes={{
            shown: outcomes,
            ready: !settled ? [] : pair.missed ? [pair.missed] : outcomes,
            settled,
            said: said.current,
          }}
          hint={hint}
        />
        {state?.challenge && !state.approved && (
          <Text type="code" size="2xl">
            {state.challenge}
          </Text>
        )}
        <HStack gap={3} wrap="wrap" hAlign="center">
          {shown && (
            <Text>
              Showing {position}
              {!shown.detectedCorners && ' · No outline'}
            </Text>
          )}
          {state?.approved && (
            <Text>
              {pages.length} {pages.length === 1 ? 'page' : 'pages'} in review
            </Text>
          )}
          {/* An approved pairing has no deadline. */}
          {pair.until !== undefined && <Remaining until={pair.until} />}
        </HStack>
        <HStack gap={2} wrap="wrap" hAlign="center" vAlign="center">
          {state?.challenge && !state.approved && (
            <Button
              label="Approve"
              variant="primary"
              isDisabled={!state.connected}
              onClick={() => {
                approve.current = state.challenge;
                void link.current?.refresh();
              }}
            />
          )}
          {state?.approved && (
            <Button
              label="Capture"
              variant="primary"
              aria-keyshortcuts="Space"
              isDisabled={!ready || !!queued}
              onClick={(event) => {
                capture();
                // After a click, leave Space and N to the panel.
                if (event.detail) event.currentTarget.blur();
              }}
            />
          )}
          {state?.approved && controls}
          {state || qr ? (
            <Button
              label={state?.approved ? 'Unpair' : 'Cancel pairing'}
              onClick={() => {
                onLost();
                stop(state?.approved ? 'Phone unpaired' : 'Pairing cancelled');
              }}
            />
          ) : (
            !live && <Button label="New QR code" onClick={() => select(true)} />
          )}
          {state?.approved && mode === 'append' && (
            <Switch
              label="Auto capture"
              labelTooltip="The same switch as on the phone. Takes each page once it is steady. Turn it off to pause. Undo, Delete, a declined page, a failed shot or one without an outline also pause it."
              value={autoOn}
              isDisabled={!connected}
              onChange={(on, event) => {
                setAuto(on);
                releaseFocus(event.target);
              }}
            />
          )}
          {state?.approved && (
            <Switch
              label="Sounds"
              labelTooltip="Two rising notes when a page arrives. Two low falling notes when a page is declined, or a shot or transfer fails."
              value={sounds.enabled}
              onChange={(on, event) => {
                sounds.enable(on);
                releaseFocus(event.target);
              }}
            />
          )}
        </HStack>
      </VStack>
    </section>
  );
  const editorStatus = !state?.approved
    ? 'Phone not paired'
    : connected
      ? 'Phone paused'
      : 'Phone not responding';
  return {
    panel,
    active: phone && live,
    connected,
    approved: state?.approved,
    capture,
    saved,
    removed,
    editorStatus,
    busy,
    // The shot that can still bring a page, also while reconnecting.
    underway: shot ?? (phone && queued && state?.camera ? nextShot(state.camera, receipt) : undefined),
  };
}
