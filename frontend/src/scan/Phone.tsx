import {useLayoutEffect, useState, useRef} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {access} from '../tailnet';
import {Guide} from './guidance';
import {Viewfinder, useCaptureSettings} from './Scanner';
import {
  PHONE,
  closeLink,
  Ended,
  request,
  watch,
  type Mode,
  type Receipt,
  type Status,
} from './link';
import type {Page} from './pages';
import {scanKey, seal} from './transfer';

type State = Status & {mode: Mode; epoch: number; receipt: Receipt; pending: boolean};
type Shot = {epoch: number; seq: number; body?: Uint8Array<ArrayBuffer>; upload?: AbortController};
type Camera = {
  state: State;
  busy: boolean;
  count: number;
  notice: string;
  capture: (page: Page) => void;
};

function connect(
  fragment: string,
  update: (camera: Camera | null) => void,
  notify: (message: string) => void,
  finish: (message: string) => void,
) {
  let token: string;
  let closed = false;
  let shot: Shot | undefined;
  let stop: (() => void) | undefined;
  let count = 0;
  let notice = '';
  function clear() {
    shot?.upload?.abort();
    shot = undefined;
  }
  function close() {
    closed = true;
    stop?.();
    clear();
    if (token) closeLink(PHONE, {token});
  }

  async function upload(current: Shot) {
    const controller = new AbortController();
    current.upload = controller;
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
        signal: AbortSignal.any([controller.signal, AbortSignal.timeout(25000)]),
      });
      if (response.status === 410 && shot === current)
        finish('Pairing ended. Check the desktop for the last page.');
    } catch {
      // The next status decides whether to retry these exact bytes.
    } finally {
      current.upload = undefined;
    }
  }
  async function start() {
    const [invite, secret] = fragment.slice(1).split('.');
    const key = await scanKey(secret);
    if (closed) return;
    const response = await request(PHONE, {action: 'claim', invite}, AbortSignal.timeout(6000));
    const claimed = await response.json();
    token = claimed.token;
    if (closed) return close();
    stop = watch(
      async (signal) => {
        const res = await request(PHONE, {action: 'poll', token}, signal);
        const state: State = await res.json();
        signal.throwIfAborted();
        if (shot && state.receipt.seq === shot.seq) {
          if (state.receipt.accepted) count++;
          notice = state.receipt.accepted
            ? `Desktop received capture ${shot.seq}`
            : 'Page declined. Check the desktop.';
          clear();
        }
        if (shot && shot.epoch !== state.epoch) {
          clear();
          notice = 'Capture cancelled on desktop';
        }
        if (!state.connected || !state.approved || state.mode === 'pause') {
          update(null);
          notify(
            !state.connected
              ? 'Desktop disconnected · Reconnecting…'
              : !state.approved
                ? `Confirm ${claimed.challenge} on the desktop`
                : ['Paused for desktop review', notice].filter(Boolean).join(' · '),
          );
        } else {
          if (shot?.body && !shot.upload && !state.pending) void upload(shot);
          function capture(page: Page) {
            if (closed || shot) throw new Error('Waiting for the desktop.');
            const current: Shot = {epoch: state.epoch, seq: state.receipt.seq + 1};
            shot = current;
            update({state, busy: true, count, notice: 'Sending…', capture});
            void seal(page, key, current.epoch, current.seq)
              .then((body) => {
                if (shot !== current) return;
                current.body = body;
                void upload(current);
              })
              .catch(() => {
                if (shot !== current) return;
                clear();
                notice = 'Cannot send. Try a lower resolution and a browser with JPEG support.';
              });
          }
          update({
            state,
            busy: !!shot,
            count,
            notice: shot ? 'Waiting for desktop receipt…' : notice,
            capture,
          });
        }
        return state.seconds;
      },
      () => {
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

function readCode() {
  return location.protocol === 'https:' &&
    access() === 'tailnet' &&
    /^#[a-f0-9]{64}\.[a-f0-9]{64}$/.test(location.hash)
    ? location.hash
    : '';
}

export default function Phone() {
  const [fragment, setFragment] = useState(readCode);
  const [message, setMessage] = useState('Scan a new QR code from the desktop.');
  const [camera, setCamera] = useState<Camera | null>(null);
  const [guide] = useState(() => new Guide());
  const settings = useCaptureSettings(true);
  const close = useRef<(() => void) | null>(null);
  const [active, setActive] = useState(false);

  useLayoutEffect(() => {
    if (!fragment) return;
    const timer = setTimeout(() => {
      setFragment('');
      setMessage('Code expired. Get a new QR code on the desktop.');
    }, 120000);
    return () => clearTimeout(timer);
  }, [fragment]);

  function finish(message: string) {
    close.current?.();
    close.current = null;
    guide.reset();
    guide.last = null;
    setCamera(null);
    setActive(false);
    setMessage(message);
  }
  useLayoutEffect(() => {
    history.replaceState(null, '', '/scanner');
    function leave() {
      finish('Disconnected. Check the desktop for the last page.');
      setFragment('');
    }
    function replace() {
      leave();
      setFragment(readCode());
      history.replaceState(null, '', '/scanner');
    }
    window.addEventListener('pagehide', leave);
    window.addEventListener('hashchange', replace);
    return () => {
      close.current?.();
      window.removeEventListener('pagehide', leave);
      window.removeEventListener('hashchange', replace);
    };
  }, []);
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
                setFragment('');
                setActive(true);
                close.current = connect(fragment, setCamera, setMessage, finish);
              }}
            />
          )}
        </VStack>
      )}
    </main>
  );
}
