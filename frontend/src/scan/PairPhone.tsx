import {useLayoutEffect, useEffectEvent, useRef, useState, type ReactNode} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Switch} from '@astryxdesign/core/Switch';
import {Text} from '@astryxdesign/core/Text';
import {qrPath} from '../tailnet';
import {Announcement} from './Announcement';
import {LastCapture} from './LastCapture';
import type {Page} from './pages';
import {
  DESKTOP,
  Ended,
  closeLink,
  request,
  watch,
  type CameraReport,
  type CaptureRequest,
  type Mode,
  Receiver,
  movedOn,
  nextRead,
  shotUnderway,
  type Status,
} from './link';
import {lastReceived} from './review';
import {Cues, useSounds} from './sound';
import {newSecret, scanKey, receivedPage, unseal} from './transfer';

type State = Status & {
  challenge: string | null;
  pending: number | null;
  camera: CameraReport | null;
  capture: number | null;
  clock: number;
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
  receipt?: Receiver['receipt'];
  last?: Receiver['last'];
};

const RETRYING = 'Retrying page transfer…';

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

function status({message, qr, state, retrying}: Pairing, stopped: boolean, mode: Mode) {
  if (message) return message;
  if (qr) return 'Scan with a phone on your tailnet';
  if (!state?.challenge) return stopped ? 'Phone disconnected' : 'Starting pairing…';
  if (!state.connected) return 'Phone disconnected · Reconnecting…';
  if (!state.approved) return 'Approve only if this matches the phone';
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

async function invite() {
  const secret = newSecret();
  const key = await scanKey(secret);
  const res = await request(DESKTOP, {action: 'open'}, AbortSignal.timeout(6000));
  const {owner, invite, url} = await res.json();
  return {owner, key, qr: qrPath(`${url}/scanner#${invite}.${secret}`)};
}

export function usePhone(
  enabled: boolean,
  mode: Mode,
  pages: Page[],
  onPage: (page: Page) => void,
  onLost: () => void,
) {
  const [pair, setPair] = useState<Pairing>({});
  const [attempt, restart] = useState(0);
  const approve = useRef<string | null>(null);
  const current = useRef({epoch: 0, mode});
  const sequence = useRef(0);
  const requested = useRef<CaptureRequest | undefined>(undefined);
  const clockOffset = useRef(0);
  const receiver = useRef<Receiver | null>(null);
  const link = useRef<ReturnType<typeof watch> | null>(null);
  const cues = useRef(new Cues());
  const sounds = useSounds(enabled && attempt >= 0);
  const cue = useEffectEvent(sounds.play);
  // In order of arrival, across documents and links.
  const [received, setReceived] = useState<string[]>([]);
  const {last, receipt} = pair;
  const forget = last && !pages.some((page) => page.id === last.id) ? last.seq : undefined;
  const forgotten = useEffectEvent(() => forget);
  const accept = useEffectEvent(onPage);
  const lost = useEffectEvent(onLost);

  function saved(pages: Page[]) {
    const inbox = receiver.current;
    if (!inbox) return;
    inbox.saved(pages);
    const {last} = inbox;
    setPair((prev) => ({...prev, last, result: undefined}));
  }

  // Each change of intent cancels captures, even if the phone misses a
  // short pause or a JPEG finishes decoding after Cancel.
  useLayoutEffect(() => {
    receiver.current?.cancel();
    cues.current.cancel();
    requested.current = undefined;
    setPair((prev) => ({
      ...prev,
      missed: undefined,
      result: undefined,
      removed: undefined,
      shot: undefined,
      state: prev.state && {...prev.state, camera: null, capture: null},
    }));
    current.current = {mode, epoch: current.current.epoch + 1};
  }, [mode]);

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

  useLayoutEffect(() => {
    setPair({});
    approve.current = null;
    requested.current = undefined;
    if (!enabled || attempt < 0) return;
    const inbox = new Receiver();
    receiver.current = inbox;
    cues.current = new Cues();
    let closed = false;
    let owner: string;
    let status: ReturnType<typeof watch> | undefined;
    function close() {
      closed = true;
      status?.stop();
      if (link.current === status) link.current = null;
      inbox.cancel();
      if (receiver.current === inbox) receiver.current = null;
      if (owner) {
        closeLink(DESKTOP, {owner});
        owner = '';
      }
    }
    function end(message: string) {
      cue(cues.current.ended());
      close();
      lost();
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
            accept,
          )
          .then((result) => {
            if (!closed && result) {
              const {receipt, last} = inbox;
              const retrying = receipt?.seq !== seq;
              cue(cues.current.transfer(seq, receipt));
              if (retrying) {
                status?.retryTransfer(
                  () => current.current.epoch === epoch && (inbox.receipt?.seq ?? 0) < seq,
                );
              } else if (receipt?.accepted && last) {
                setReceived((prev) => [...prev, last.id]);
              }
              setPair((prev) => ({
                ...prev,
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
              forget: forgotten(),
            },
            signal,
          );
          const state: State = await res.json();
          signal.throwIfAborted();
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
          cue(cues.current.status(state, (inbox.receipt?.seq ?? 0) + 1, !!missed));
          const until = lastStatus + state.seconds * 1000;
          if (state.challenge && !state.connected) lost();
          setPair((prev) => ({
            ...prev,
            ...(movedOn(prev.state, state) && {
              result: undefined,
              removed: undefined,
              missed: undefined,
              shot: state.connected && state.camera?.state === 'capturing',
            }),
            message: undefined,
            ...(missed && {missed}),
            qr: state.challenge ? undefined : prev.qr,
            state,
            // The relay rounds down to seconds. Keep the clock ticking on
            // the same beat until the deadline changes (e.g. approval).
            until: prev.until && Math.abs(prev.until - until) < 1000 ? prev.until : until,
          }));
          const seq = nextRead(state, intent, current.current, inbox.receipt);
          if (seq) receive(seq, intent.epoch);
          return state;
        },
        () => {
          if (performance.now() - lastStatus >= 6000) {
            lost();
            cue(cues.current.ended());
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
  }, [enabled, attempt]);

  const {state, qr, message} = pair;
  const connected = !!state?.connected && state.approved;
  const busy =
    connected &&
    (!!state.capture ||
      !!state.pending ||
      state.camera?.state === 'capturing' ||
      state.camera?.state === 'sending' ||
      state.camera?.state === 'retrying');
  const ready =
    connected &&
    !state.pending &&
    !state.capture &&
    (state.camera?.state === 'ready' || state.camera?.state === 'failed');
  function capture() {
    if (!ready || !state?.camera || requested.current || mode === 'pause') return;
    // Estimate relay time from the last reply. Transit time only shortens
    // the four-second delivery window, including on a delayed first poll.
    const command = {
      id: ++sequence.current,
      version: state.camera.version,
      expires: Math.floor(performance.now() + clockOffset.current) + 4000,
    };
    requested.current = command;
    cues.current.requested();
    setPair((prev) => ({
      ...prev,
      state: prev.state && {...prev.state, capture: command.id},
      missed: undefined,
      removed: undefined,
      result: undefined,
    }));
    void link.current?.refresh();
  }

  const text = status(pair, attempt < 0, mode);
  const result =
    pair.missed ??
    (pair.removed !== undefined ? `Removed capture ${pair.removed}` : pair.result);
  // Announce each outcome once. Skip the steps of a shot that goes well or is
  // cancelled on the phone. A problem with the phone takes precedence over
  // the last result, but not over a missed attempt to try again.
  const idle = connected && state.camera?.state === 'ready';
  const settled = connected && !busy ? (pair.missed ?? (idle ? result : undefined)) : undefined;
  const quiet = (busy && text !== RETRYING) || (idle && !!pair.shot && !settled);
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
        </HStack>
        <Announcement text={quiet ? '' : (settled ?? text)} immediate={quiet || !!settled} />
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
              isDisabled={!ready}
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
              label={state?.approved ? 'Disconnect' : 'Cancel pairing'}
              onClick={() => {
                onLost();
                restart(-1);
              }}
            />
          ) : (
            (message || attempt < 0) && (
              <Button label="New QR code" onClick={() => restart((n) => Math.max(1, n + 1))} />
            )
          )}
          {state?.approved && (
            <Switch
              label="Sounds"
              labelTooltip="Two rising notes when a page arrives. Two low falling notes when a page is declined, or a shot or transfer fails."
              value={sounds.enabled}
              onChange={(on, event) => {
                sounds.enable(on);
                // After a click, leave Space to the shutter.
                if (!event.target.matches(':focus-visible')) event.target.blur();
              }}
            />
          )}
        </HStack>
      </VStack>
    </section>
  );
  const active = enabled && attempt >= 0 && (!!state || !!qr || !message);
  const editorStatus = !state?.approved
    ? 'Phone not paired'
    : connected
      ? 'Phone paused'
      : 'Phone reconnecting…';
  return {
    panel,
    active,
    connected,
    approved: state?.approved,
    capture,
    saved,
    editorStatus,
    busy,
    underway: state && shotUnderway(state, receipt),
  };
}
