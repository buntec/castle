import {useLayoutEffect, useEffectEvent, useRef, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {HStack, VStack} from '@astryxdesign/core/Layout';
import {Text} from '@astryxdesign/core/Text';
import {qrPath} from '../tailnet';
import type {Page} from './pages';
import {
  DESKTOP,
  Ended,
  closeLink,
  request,
  watch,
  type Mode,
  Receiver,
  nextRead,
  type Status,
} from './link';
import {newSecret, scanKey, receivedPage, unseal} from './transfer';

type State = Status & {challenge: string | null; pending: number | null};
type Pairing = {
  qr?: ReturnType<typeof qrPath>;
  state?: State;
  until?: number;
  message?: string;
  result?: string;
  receipt?: Receiver['receipt'];
  last?: Receiver['last'];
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

function status({message, qr, state}: Pairing, stopped: boolean, mode: Mode) {
  if (message) return message;
  if (qr) return 'Scan with a phone on your tailnet';
  if (!state?.challenge) return stopped ? 'Phone disconnected' : 'Starting pairing…';
  if (!state.connected) return 'Phone disconnected · Reconnecting…';
  if (!state.approved) return 'Approve only if this matches the phone';
  if (state.pending) return 'Receiving page…';
  return mode === 'single' ? 'Take one photo on the phone' : 'Phone connected';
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
  const receiver = useRef<Receiver | null>(null);
  const link = useRef<ReturnType<typeof watch> | null>(null);
  const {last, receipt} = pair;
  const forget = last && !pages.some((page) => page.id === last.id) ? last.seq : undefined;
  const forgotten = useEffectEvent(() => forget);
  const accept = useEffectEvent(onPage);
  const lost = useEffectEvent(onLost);

  // Each change of intent cancels captures, even if the phone misses a
  // short pause or a JPEG finishes decoding after Cancel.
  useLayoutEffect(() => {
    receiver.current?.cancel();
    current.current = {mode, epoch: current.current.epoch + 1};
  }, [mode]);

  // Send the receipt after React has committed the page and any resulting
  // mode change together. Otherwise it can look removed for one poll.
  useLayoutEffect(() => {
    void link.current?.refresh();
  }, [mode, receipt, forget]);

  useLayoutEffect(() => {
    setPair({});
    approve.current = null;
    if (!enabled || attempt < 0) return;
    const inbox = new Receiver();
    receiver.current = inbox;
    let closed = false;
    let owner: string;
    let status: ReturnType<typeof watch> | undefined;
    function close() {
      closed = true;
      status?.stop();
      if (link.current === status) link.current = null;
      inbox.cancel();
      if (owner) {
        closeLink(DESKTOP, {owner});
        owner = '';
      }
    }
    function end(message: string) {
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
              if (receipt?.seq !== seq) {
                status?.retryTransfer(
                  () => current.current.epoch === epoch && (inbox.receipt?.seq ?? 0) < seq,
                );
              }
              setPair((prev) => ({...prev, result, receipt, last}));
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
              receipt: inbox.receipt,
              forget: forgotten(),
            },
            signal,
          );
          const state: State = await res.json();
          signal.throwIfAborted();
          lastStatus = performance.now();
          const until = lastStatus + state.seconds * 1000;
          if (state.challenge && !state.connected) lost();
          setPair((prev) => ({
            ...prev,
            message: undefined,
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
          if (performance.now() - lastStatus >= 6000) lost();
          setPair((prev) => ({
            ...prev,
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

  const {state, qr, result, message} = pair;
  const connected = !!state?.connected && state.approved;
  const panel = (
    <section style={{overflow: 'auto', alignContent: 'center'}}>
      <VStack hAlign="center" gap={3}>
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
        <output>{status(pair, attempt < 0, mode)}</output>
        {state?.challenge && !state.approved && (
          <Text type="code" size="2xl">
            {state.challenge}
          </Text>
        )}
        {pair.until !== undefined && <Remaining until={pair.until} />}
        {state?.approved && (
          <Text>
            {pages.length} {pages.length === 1 ? 'page' : 'pages'} in review
          </Text>
        )}
        {result && <output>{result}</output>}
        <HStack gap={2}>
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
  return {panel, active, connected, editorStatus, receiving: connected && !!state.pending};
}
