import {useLayoutEffect, useState, useRef} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {Announcement} from './Announcement';
import {Guide} from './guidance';
import type {HintCode} from './hints';
import {Viewfinder, useCaptureSettings} from './Scanner';
import {
  PHONE,
  AutoSwitch,
  GuidanceReport,
  PhoneShutter,
  type Auto,
  type CameraState,
  type CaptureRequest,
  CONTACT_MS,
  Ended,
  captures,
  request,
  shotAction,
  unpairPhone,
  watch,
  type Mode,
  type Pause,
  type Receipt,
  type Status,
} from './link';
import type {Page} from './pages';
import {scanKey, seal} from './transfer';
import {ScreenAwake} from './wakeLock';

type State = Status & {
  clock: number;
  capture: CaptureRequest | null;
  mode: Mode;
  epoch: number;
  round: number;
  receipt: Receipt;
  pending: boolean;
  forget: number;
  auto: Auto;
};
type Shot = {
  epoch: number;
  seq: number;
  sheet: Guide['last'];
  attempts: number;
  body?: Uint8Array<ArrayBuffer>;
  upload?: AbortController;
};
type Camera = {
  state: State;
  busy: boolean;
  stuck: boolean;
  report: (state: CameraState, shoot: () => void, hint: HintCode | null) => void;
  auto: Auto;
  setAuto: (on: boolean, pause?: Pause) => void;
  count: number;
  notice: string;
  capture: (page: Page, sheet: Guide['last']) => void;
};

const AWAY = 'Scanner closed on the desktop · This phone stays paired';

// `rest` lets the phone sleep while the desktop doesn't need it. The next live
// frame keeps it awake again.
export function connect(
  fragment: string,
  guide: Guide,
  update: (camera: Camera | null) => void,
  notify: (message: string) => void,
  rest: () => void,
  finish: (message: string) => void,
) {
  let token: string;
  let closed = false;
  let shot: Shot | undefined;
  let status: ReturnType<typeof watch> | undefined;
  const shutter = new PhoneShutter();
  const guidance = new GuidanceReport(() => void status?.refresh());
  const auto = new AutoSwitch();
  let shown: Camera | null = null;
  let count = 0;
  let notice = '';
  let view = '';
  let round: number | undefined; // Tells scans apart, also after sleep.
  let contact = performance.now(); // With the desktop.
  // Undo can reinstate the last page. Retain only its tiny detection
  // grids, never the image, until another receipt or disconnect.
  let last: {seq: number; removed?: Guide['last']} | undefined;

  function show(camera: Camera | null) {
    shown = camera;
    update(camera);
  }
  // The switch belongs to the pairing, so it outlasts each viewfinder.
  function setAuto(on: boolean, pause?: Pause) {
    if (closed) return;
    auto.set(on, pause);
    if (shown) show({...shown, auto: auto.state});
    void status?.refresh();
  }
  // A notice belongs to the view it appeared in. Don't repeat it after a
  // pause or reconnect, but keep one that arrives with the change.
  function enter(next: string) {
    if (next !== view) notice = '';
    view = next;
  }
  function restIfAlone() {
    if (performance.now() - contact >= CONTACT_MS) rest();
  }
  function clear() {
    shot?.upload?.abort();
    shot = undefined;
  }
  function close() {
    closed = true;
    status?.stop();
    guidance.reset();
    clear();
    last = undefined;
    if (token) unpairPhone(token);
  }

  async function upload(current: Shot) {
    const controller = new AbortController();
    current.upload = controller;
    current.attempts++;
    // Allow 30 seconds for setup plus one second per 64 KiB. Status
    // requests continue independently and close() aborts an ongoing upload.
    const timeout = 30000 + Math.ceil((current.body?.byteLength ?? 0) / 65536) * 1000;
    try {
      const response = await fetch('/api/scan/page', {
        method: 'POST',
        credentials: 'omit',
        cache: 'no-store',
        redirect: 'error',
        headers: {
          'X-Scan-Token': token,
          'X-Scan-Epoch': String(current.epoch),
          'X-Scan-Seq': String(current.seq),
        },
        body: current.body,
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(timeout)]),
      });
      if (response.ok) return;
      if (response.status === 410) {
        if (shot === current) finish('Pairing ended. Check the desktop for the last page.');
        return;
      }
    } catch {
      // The next status decides whether to retry these exact bytes.
    } finally {
      current.upload = undefined;
    }
    if (shot === current) status?.retryTransfer(() => shot === current && !current.upload);
  }
  async function start() {
    const [invite, secret] = fragment.slice(1).split('.');
    const key = await scanKey(secret);
    if (closed) return;
    const response = await request(PHONE, {action: 'claim', invite}, AbortSignal.timeout(6000));
    const claimed = await response.json();
    token = claimed.token;
    if (closed) return close();
    status = watch<State>(
      async (signal, seen) => {
        // A held poll can report an empty slot just before an upload lands,
        // then arrive after the upload succeeds. Only a later poll can retry it.
        const retrySeq = shot?.body && !shot.upload ? shot.seq : undefined;
        const started = performance.now();
        const {changes} = auto;
        const carried = guidance.take();
        const res = await request(
          PHONE,
          {
            action: 'poll',
            token,
            // Guidance changes nothing here, so the relay would hold the
            // reply. Under a stream of hints, none would ever arrive.
            seen: carried ? undefined : seen,
            camera: shutter.camera,
            guidance: carried,
            auto: changes,
          },
          signal,
        );
        const state: State = await res.json();
        signal.throwIfAborted();
        guidance.done(carried);
        // The phone may have missed that the last scan ended. What became of
        // its captures counts, but is no news in this one.
        const next = state.round !== round;
        round = state.round;
        auto.enter(round);
        auto.receive(state, changes, started);
        const action = shot && shotAction(shot, state, retrySeq);
        // The desktop rarely checks in while its scanner is closed.
        const away = state.approved && state.mode === 'away';
        const active = state.connected && state.approved && captures(state.mode);
        enter(active ? 'camera' : away ? 'away' : state.connected ? 'paused' : 'offline');
        if (state.connected) contact = performance.now();
        if (away) rest();
        else restIfAlone();
        if (shot && action === 'accepted') {
          count++;
          // A late shot cancelled by Save must not displace the sheet
          // still under the camera. Only a receipt commits the new one.
          guide.last = shot.sheet;
          last = {seq: shot.seq};
          notice = `Desktop received capture ${shot.seq}`;
          clear();
        } else if (shot && (action === 'declined' || action === 'cancelled')) {
          // The desktop pauses Auto capture for a page it declines or removes.
          // Only this end knows that a shot was lost. The next poll says so.
          if (action === 'cancelled' && !next) auto.set(false, 'cancelled');
          notice =
            action === 'declined'
              ? 'Page declined. Check the desktop.'
              : 'Capture cancelled on desktop';
          clear();
        }
        if (last && state.forget === last.seq && last.removed === undefined) {
          last.removed = guide.last;
          guide.last = null;
          notice = 'Capture removed on desktop';
        } else if (last && state.forget !== last.seq && last.removed !== undefined) {
          guide.last = last.removed;
          last.removed = undefined;
          notice = 'Capture restored on desktop';
        }
        if (next) notice = '';
        if (!active) {
          shutter.reset();
          guidance.reset();
          show(null);
          notify(
            away
              ? AWAY
              : !state.connected
                ? 'Desktop disconnected · Reconnecting…'
                : !state.approved
                  ? `Confirm ${claimed.challenge} on the desktop`
                  : ['Paused for desktop review', notice].filter(Boolean).join(' · '),
          );
        } else {
          if (action === 'retry' && shot) void upload(shot);
          if (!shot) shutter.receive(state, performance.now() - started);
          function report(camera: CameraState, shoot: () => void, hint: HintCode | null) {
            // Tell the desktop when an upload needs another attempt.
            if (camera === 'sending' && shot && shot.attempts > 1) camera = 'retrying';
            const page = shot?.seq ?? state.receipt.seq + 1;
            const changed = shutter.report(state.epoch, camera, shoot, page);
            guidance.report(shutter.camera!.version, hint);
            if (changed) void status?.refresh();
          }
          function capture(page: Page, sheet: Guide['last']) {
            if (closed || shot) throw new Error('Waiting for the desktop.');
            const current: Shot = {
              epoch: state.epoch,
              seq: state.receipt.seq + 1,
              sheet,
              attempts: 0,
            };
            shot = current;
            show({...live, auto: auto.state, busy: true, stuck: false, notice: 'Sending…'});
            void seal(page, key, current.epoch, current.seq)
              .then((body) => {
                if (shot !== current) return;
                current.body = body;
                void upload(current);
              })
              .catch(() => {
                if (shot !== current) return;
                clear();
                auto.set(false, 'failed');
                shutter.sendFailed(current.epoch);
                notice = '';
                void status?.refresh({fresh: true});
              });
          }
          const stuck = !!shot && shot.attempts >= 3 && !state.pending;
          const live: Camera = {
            state,
            busy: !!shot,
            stuck,
            report,
            count,
            auto: auto.state,
            setAuto,
            notice: !shot
              ? shutter.hasSendFailure(state.epoch)
                ? 'Cannot send. Try a lower resolution and a browser with JPEG support.'
                : notice
              : stuck
                ? 'Transfer keeps failing. Unpair and retry at a lower resolution.'
                : 'Waiting for desktop receipt…',
            capture,
          };
          show(live);
        }
        return state;
      },
      () => {
        enter('offline');
        restIfAlone();
        shutter.reset();
        guidance.reset();
        show(null);
        notify('Connection interrupted · Reconnecting…');
      },
      finish,
    );
  }
  void start().catch((error) => {
    if (!closed)
      finish(
        error instanceof Ended
          ? error.message
          : 'Connection failed. Get a new QR code on the desktop.',
      );
  });
  return close;
}

export default function Phone({fragment, clear}: {fragment: string; clear: () => void}) {
  const [message, setMessage] = useState('Scan a new QR code from the desktop.');
  const [camera, setCamera] = useState<Camera | null>(null);
  const [guide] = useState(() => new Guide());
  const [awake] = useState(() => new ScreenAwake());
  const settings = useCaptureSettings(true);
  const close = useRef<(() => void) | null>(null);
  const [active, setActive] = useState(false);

  useLayoutEffect(
    () => () => {
      close.current?.();
      awake.release();
    },
    [awake],
  );

  function finish(message: string) {
    close.current?.();
    close.current = null;
    awake.release();
    guide.reset();
    guide.last = null;
    setCamera(null);
    setActive(false);
    setMessage(message);
  }
  const mode = camera?.state.mode === 'single' ? 'One shot requested' : 'Connected';
  const text = fragment ? 'Send captures to this desktop until you unpair?' : message;
  // The desktop's receipt follows a shot. Only a stuck transfer needs action.
  const quiet = camera?.busy && !camera.stuck;
  return (
    <main
      style={{
        height: '100dvh',
        display: 'grid',
        gridTemplateRows: 'auto minmax(0,1fr)',
        padding: 'var(--spacing-3)',
        gap: 'var(--spacing-2)',
      }}>
      <HStack hAlign="between" vAlign="center">
        <Text weight="semibold">Castle · Phone scanner</Text>
        {active && (
          <Button
            label="Unpair"
            onClick={() => {
              finish('Unpaired. Check the desktop for the last page.');
            }}
          />
        )}
      </HStack>
      <Announcement text={quiet ? '' : camera ? camera.notice || mode : text} immediate />
      {camera ? (
        <section
          style={{
            display: 'grid',
            gridTemplateRows: 'auto minmax(0,1fr)',
            gap: 'var(--spacing-2)',
          }}>
          <output aria-hidden="true">
            {mode} · {camera.notice || 'Ready to send'}
          </output>
          <Viewfinder
            key={camera.state.epoch}
            guide={guide}
            captureSettings={settings}
            confirming={camera.busy}
            onCamera={(state, shoot, hint) => {
              awake.camera(state);
              camera.report(state, shoot, hint);
            }}
            paired={camera}
            count={camera.count}
            single={camera.state.mode === 'single'}
            onCapture={camera.capture}
          />
        </section>
      ) : (
        <VStack hAlign="center" vAlign="center" gap={3}>
          <output aria-hidden="true">{text}</output>
          {fragment && (
            <Button
              variant="primary"
              label="Request pairing"
              onClick={() => {
                setMessage('Requesting approval…');
                clear();
                setActive(true);
                const rest = () => awake.release();
                close.current = connect(fragment, guide, setCamera, setMessage, rest, finish);
              }}
            />
          )}
        </VStack>
      )}
    </main>
  );
}
