import {useLayoutEffect, useState, useRef} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {Guide} from './guidance';
import {Viewfinder, useCaptureSettings} from './Scanner';
import {
  PHONE,
  PhoneShutter,
  type CameraState,
  type CaptureRequest,
  closeLink,
  Ended,
  request,
  shotAction,
  watch,
  type Mode,
  type Receipt,
  type Status,
} from './link';
import type {Page} from './pages';
import {scanKey, seal} from './transfer';

type State = Status & {
  clock: number;
  capture: CaptureRequest | null;
  mode: Mode;
  epoch: number;
  receipt: Receipt;
  pending: boolean;
  forget: number;
};
type Shot = {
  epoch: number;
  seq: number;
  id: string;
  attempts: number;
  body?: Uint8Array<ArrayBuffer>;
  upload?: AbortController;
};
type Camera = {
  state: State;
  busy: boolean;
  failed: boolean;
  report: (state: CameraState, shoot: () => void) => void;
  pause: number;
  count: number;
  notice: string;
  capture: (page: Page) => void;
};

function connect(
  fragment: string,
  guide: Guide,
  update: (camera: Camera | null) => void,
  notify: (message: string) => void,
  finish: (message: string) => void,
) {
  let token: string;
  let closed = false;
  let shot: Shot | undefined;
  let status: ReturnType<typeof watch> | undefined;
  const shutter = new PhoneShutter();
  let failed = false;
  let count = 0;
  let notice = '';
  // Undo can reinstate the last page. Retain only its tiny detection
  // grids, never the image, until another shot or disconnect.
  let last: {id: string; seq: number; removed?: Guide['last']} | undefined;
  let pause = 0;

  function forget(id: string) {
    if (guide.last?.captureId === id) guide.last = null;
    // Avoid automatically resending the same page after Undo or a limit error.
    pause++;
  }

  function clear() {
    shot?.upload?.abort();
    shot = undefined;
  }
  function close() {
    closed = true;
    status?.stop();
    clear();
    last = undefined;
    if (token) closeLink(PHONE, {token});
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
        const res = await request(PHONE, {action: 'poll', token, seen, camera: shutter.camera}, signal);
        const state: State = await res.json();
        signal.throwIfAborted();
        const action = shot && shotAction(shot, state, retrySeq);
        if (shot && action === 'accepted') {
          count++;
          last = {id: shot.id, seq: shot.seq};
          notice = `Desktop received capture ${shot.seq}`;
          clear();
        } else if (shot && (action === 'declined' || action === 'cancelled')) {
          forget(shot.id);
          notice =
            action === 'declined'
              ? 'Page declined. Check the desktop.'
              : 'Capture cancelled on desktop';
          clear();
        }
        if (last && state.forget === last.seq && last.removed === undefined) {
          last.removed = guide.last?.captureId === last.id ? guide.last : null;
          forget(last.id);
          notice = 'Capture removed on desktop';
        } else if (last && state.forget !== last.seq && last.removed !== undefined) {
          guide.last = last.removed;
          last.removed = undefined;
          notice = 'Capture restored on desktop';
        }
        if (!state.connected || !state.approved || state.mode === 'pause') {
          shutter.reset();
          update(null);
          notify(
            !state.connected
              ? 'Desktop disconnected · Reconnecting…'
              : !state.approved
                ? `Confirm ${claimed.challenge} on the desktop`
                : ['Paused for desktop review', notice].filter(Boolean).join(' · '),
          );
        } else {
          if (action === 'retry' && shot) void upload(shot);
          if (!shot) shutter.receive(state, performance.now() - started);
          function report(camera: CameraState, shoot: () => void) {
            if (shutter.report(state.epoch, camera, shoot)) void status?.refresh();
          }
          function capture(page: Page) {
            if (closed || shot) throw new Error('Waiting for the desktop.');
            const current: Shot = {
              epoch: state.epoch,
              seq: state.receipt.seq + 1,
              id: page.id,
              attempts: 0,
            };
            last = undefined;
            shot = current;
            failed = false;
            update({state, busy: true, failed, report, pause, count, notice: 'Sending…', capture});
            void seal(page, key, current.epoch, current.seq)
              .then((body) => {
                if (shot !== current) return;
                current.body = body;
                void upload(current);
              })
              .catch(() => {
                if (shot !== current) return;
                forget(current.id);
                clear();
                failed = true;
                notice = 'Cannot send. Try a lower resolution and a browser with JPEG support.';
                void status?.refresh({fresh: true});
              });
          }
          update({
            state,
            busy: !!shot,
            failed,
            report,
            count,
            pause,
            notice: !shot
              ? notice
              : shot.attempts >= 3 && !state.pending
                ? 'Transfer keeps failing. Disconnect and retry at a lower resolution.'
                : 'Waiting for desktop receipt…',
            capture,
          });
        }
        return state;
      },
      () => {
        shutter.reset();
        update(null);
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
  const settings = useCaptureSettings(true);
  const close = useRef<(() => void) | null>(null);
  const [active, setActive] = useState(false);

  useLayoutEffect(
    () => () => {
      close.current?.();
    },
    [],
  );

  function finish(message: string) {
    close.current?.();
    close.current = null;
    guide.reset();
    guide.last = null;
    setCamera(null);
    setActive(false);
    setMessage(message);
  }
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
            label="Disconnect"
            onClick={() => {
              finish('Disconnected. Check the desktop for the last page.');
            }}
          />
        )}
      </HStack>
      {camera ? (
        <section
          style={{
            display: 'grid',
            gridTemplateRows: 'auto minmax(0,1fr)',
            gap: 'var(--spacing-2)',
          }}>
          <output>
            {camera.state.mode === 'single' ? 'One shot requested' : 'Connected'} ·{' '}
            {camera.notice || 'Ready to send'}
          </output>
          <Viewfinder
            key={camera.state.epoch}
            guide={guide}
            captureSettings={settings}
            confirming={camera.busy}
            sendFailed={camera.failed}
            onCamera={camera.report}
            paired
            pause={camera.pause}
            count={camera.count}
            single={camera.state.mode === 'single'}
            onCapture={camera.capture}
          />
        </section>
      ) : (
        <VStack hAlign="center" vAlign="center" gap={3}>
          <output>{fragment ? 'Send captures to this desktop scan?' : message}</output>
          {fragment && (
            <Button
              variant="primary"
              label="Request pairing"
              onClick={() => {
                setMessage('Requesting approval…');
                clear();
                setActive(true);
                close.current = connect(fragment, guide, setCamera, setMessage, finish);
              }}
            />
          )}
        </VStack>
      )}
    </main>
  );
}
