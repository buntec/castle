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
  type Receipt,
  type Status,
} from './link';
import {newSecret, scanKey, receivedPage, unseal} from './transfer';

type State = Status & {challenge: string | null; pending: number | null};
type Pairing = {qr?: ReturnType<typeof qrPath>; state?: State; message?: string; result?: string};

function status({message, qr, state}: Pairing, stopped: boolean, mode: Mode) {
  if (message) return message;
  if (qr) return 'Scan with a phone on your tailnet';
  if (!state?.challenge) return stopped ? 'Phone disconnected' : 'Starting pairing…';
  if (!state.connected) return 'Phone disconnected · Reconnecting…';
  if (!state.approved) return 'Approve only if this matches the phone';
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
  onPage: (page: Page) => void,
  onLost: () => void,
) {
  const [pair, setPair] = useState<Pairing>({});
  const [attempt, restart] = useState(0);
  const approve = useRef<string | null>(null);
  const current = useRef({epoch: 0, mode});
  const accept = useEffectEvent(onPage);
  const lost = useEffectEvent(onLost);

  // Each change of intent cancels captures, even if the phone misses a
  // short pause or a JPEG finishes decoding after Cancel.
  useLayoutEffect(() => {
    current.current = {mode, epoch: current.current.epoch + 1};
  }, [mode]);

  useLayoutEffect(() => {
    setPair({});
    approve.current = null;
    if (!enabled || attempt < 0) return;
    let closed = false;
    let owner: string;
    let stop: (() => void) | undefined;
    function close() {
      closed = true;
      stop?.();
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
      let receipt: Receipt | undefined;
      stop = watch(
        async (signal) => {
          const intent = current.current;
          const res = await request(
            DESKTOP,
            {action: 'poll', owner, ...intent, approve: approve.current, receipt},
            signal,
          );
          const state: State = await res.json();
          signal.throwIfAborted();
          if (state.challenge && !state.connected) lost();
          setPair((prev) => ({
            ...prev,
            message: undefined,
            qr: state.challenge ? undefined : prev.qr,
            state,
          }));
          // A repeated poll carries the same receipt until the server has
          // advanced. Undo and retakes never reset this sequence.
          const seq = state.pending;
          if (!seq || seq === receipt?.seq || current.current !== intent || !state.connected)
            return state.seconds;
          const {epoch} = intent;
          const frame = await request(DESKTOP, {action: 'read', owner, epoch, seq}, signal);
          const data = await frame.arrayBuffer();
          let page: Page | undefined;
          try {
            page = await receivedPage(await unseal(data, key, epoch, seq));
          } catch {
            // Reject corrupt or oversized frames without advancing review.
          }
          signal.throwIfAborted();
          if (current.current !== intent) return state.seconds;
          let result = 'Phone image unreadable. Try a lower resolution.';
          let accepted = false;
          if (page && intent.mode !== 'pause') {
            try {
              accept(page);
              accepted = true;
              result = `Received capture ${seq}`;
            } catch (error) {
              result = (error as Error).message;
            }
          }
          receipt = {seq, accepted};
          setPair((prev) => ({...prev, result}));
          return state.seconds;
        },
        () => {
          lost();
          setPair((prev) => ({
            ...prev,
            state: prev.state && {...prev.state, connected: false},
            message: 'Reconnecting…',
          }));
        },
        end,
      );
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
        {state && (
          <Text color="secondary">
            {Math.floor(state.seconds / 60)}:{String(state.seconds % 60).padStart(2, '0')} left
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
  return {panel, connected};
}
