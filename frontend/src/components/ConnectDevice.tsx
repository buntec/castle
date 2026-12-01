import {useCallback, useEffect, useRef, useState} from 'react';
import {Banner} from '@astryxdesign/core/Banner';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {useClipboard} from '@astryxdesign/core/hooks';
import {Icon} from '@astryxdesign/core/Icon';
import {IconButton} from '@astryxdesign/core/IconButton';
import {HStack, Layout, LayoutContent, LayoutFooter, VStack} from '@astryxdesign/core/Layout';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {Smartphone} from 'lucide-react';
import {ApiError, newPairingCode, SignedOut, tailnetStatus} from '../api';
import type {PairingCode, TailnetStatus} from '../api';
import {qrPath} from '../tailnet';

/** How often the open dialog asks whether castle is on the tailnet. */
const POLL_MS = 3000;

/** The QR code's side, in CSS pixels: big enough for a phone across a desk. */
const QR_SIZE = 224;

type Code = PairingCode & {expiresAt: number};

/**
 * With `castle serve --tailscale`: a header button that shows a QR code and a
 * one-time code, which sign another device in on the tailnet.
 */
export function ConnectDevice({onSignedOut}: {onSignedOut: () => void}) {
  const [status, setStatus] = useState<TailnetStatus | null>(null);
  const [isOpen, setIsOpen] = useState(false);
  // Opening asks again: a code is made only once the answer is fresh.
  const [isChecking, setIsChecking] = useState(false);

  const refresh = useCallback(
    (signal?: AbortSignal) =>
      tailnetStatus(signal)
        .then(setStatus)
        .catch((e: unknown) => {
          if (e instanceof SignedOut) onSignedOut();
          // Anything else: no button, as without --tailscale.
        }),
    [onSignedOut],
  );

  useEffect(() => {
    const abort = new AbortController();
    void refresh(abort.signal);
    return () => abort.abort();
  }, [refresh]);

  // While open, follow castle getting on (or off) the tailnet.
  useEffect(() => {
    if (!isOpen) return;
    const timer = window.setInterval(() => void refresh(), POLL_MS);
    return () => window.clearInterval(timer);
  }, [isOpen, refresh]);

  if (status == null || status.state === 'off') return null;
  return (
    <>
      <IconButton
        label="Connect a device"
        tooltip="Connect a device on the tailnet"
        icon={<Icon icon={Smartphone} size="sm" />}
        variant="ghost"
        size="sm"
        onClick={() => {
          setIsOpen(true);
          setIsChecking(true);
          void refresh().finally(() => setIsChecking(false));
        }}
      />
      <Dialog isOpen={isOpen} onOpenChange={setIsOpen} width={420}>
        {isOpen && (
          <ConnectForm
            status={status}
            isChecking={isChecking}
            onRetry={() => void refresh()}
            onClose={() => setIsOpen(false)}
            onSignedOut={onSignedOut}
          />
        )}
      </Dialog>
    </>
  );
}

function ConnectForm({
  status,
  isChecking,
  onRetry,
  onClose,
  onSignedOut,
}: {
  status: TailnetStatus;
  isChecking: boolean;
  onRetry: () => void;
  onClose: () => void;
  onSignedOut: () => void;
}) {
  const [code, setCode] = useState<Code | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [isLoading, setIsLoading] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const {copy, isCopied} = useClipboard({announce: 'Link copied'});
  const isServing = status.state === 'serving';
  // One request at a time, also when StrictMode runs effects twice.
  const inFlight = useRef(false);

  const makeCode = useCallback(() => {
    if (inFlight.current) return;
    inFlight.current = true;
    setIsLoading(true);
    setError(null);
    newPairingCode()
      .then(c => {
        setCode({...c, expiresAt: Date.now() + c.expires_in * 1000});
        setNow(Date.now());
      })
      .catch((e: unknown) => {
        if (e instanceof SignedOut) onSignedOut();
        else setError(e instanceof ApiError || e instanceof Error ? e.message : String(e));
      })
      .finally(() => {
        inFlight.current = false;
        setIsLoading(false);
      });
  }, [onSignedOut]);

  // An error from before castle got (back) on the tailnet is stale.
  useEffect(() => {
    if (isServing) setError(null);
  }, [isServing]);

  // A code as soon as castle is on the tailnet.
  useEffect(() => {
    if (isServing && !isChecking && code == null && error == null && !isLoading) makeCode();
  }, [isServing, isChecking, code, error, isLoading, makeCode]);

  useEffect(() => {
    if (code == null) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [code]);

  const left = code == null ? 0 : Math.max(0, Math.ceil((code.expiresAt - now) / 1000));
  const isExpired = code != null && left === 0;

  let content;
  if (status.state === 'error') {
    content = (
      <Banner
        status="warning"
        title="Not on the tailnet yet"
        description={`${status.message}. castle keeps trying.`}
        endContent={<Button label="Check again" size="sm" onClick={onRetry} />}
      />
    );
  } else if (status.state !== 'serving' || (code == null && error == null)) {
    content = (
      <HStack gap={2} vAlign="center">
        <Spinner size="sm" label="Connecting to the tailnet" />
        <Text color="secondary">Connecting to the tailnet…</Text>
      </HStack>
    );
  } else if (error != null) {
    content = <Banner status="error" title="No code" description={error} />;
  } else if (code != null) {
    const {size, path} = qrPath(code.link);
    content = (
      <VStack gap={3} hAlign="center">
        <svg
          width={QR_SIZE}
          height={QR_SIZE}
          viewBox={`0 0 ${size} ${size}`}
          role="img"
          aria-label="QR code that opens castle on the tailnet and signs the device in"
          shapeRendering="crispEdges"
          opacity={isExpired ? 0.2 : 1}
        >
          {/* Dark on light whatever the theme: what cameras read best. */}
          <rect width={size} height={size} fill="white" />
          <path d={path} fill="black" />
        </svg>
        <Text type="code" size="2xl" weight="semibold" hasStrikethrough={isExpired}>
          {code.code}
        </Text>
        <Text color="secondary" justify="center">
          {isExpired
            ? 'This code has expired.'
            : `Scan it with the device's camera, or open ${code.url} there and enter the code. ` +
              `It works once, for ${formatLeft(left)}.`}
        </Text>
      </VStack>
    );
  }

  return (
    <Layout
      header={
        <DialogHeader
          title="Connect a device"
          subtitle="Sign a phone, tablet or computer on your tailnet in"
          onOpenChange={onClose}
        />
      }
      content={<LayoutContent>{content}</LayoutContent>}
      footer={
        <LayoutFooter>
          <HStack gap={2} hAlign="end">
            {code != null && !isExpired && (
              <Button
                label={isCopied ? 'Copied' : 'Copy link'}
                tooltip="For a computer: open the link there"
                onClick={() => void copy(code.link)}
              />
            )}
            <Button
              label="New code"
              variant={isExpired ? 'primary' : 'secondary'}
              isDisabled={!isServing}
              isLoading={isLoading}
              onClick={makeCode}
            />
          </HStack>
        </LayoutFooter>
      }
    />
  );
}

function formatLeft(seconds: number): string {
  const m = Math.floor(seconds / 60);
  const s = seconds % 60;
  return `${m}:${String(s).padStart(2, '0')}`;
}
