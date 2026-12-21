import {lazy, Suspense} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {Icon} from '@astryxdesign/core/Icon';
import {ScanLine} from 'lucide-react';

type Props = {onClose: () => void};

// A tab left open across a server update can request an obsolete chunk.
// Keep that failure local to Scan and let the user finish other work.
const Scanner = lazy(() =>
  import('../scan/Scanner').catch(() => ({
    default: ({onClose}: Props) => <ScanStatus failed onClose={onClose} />,
  })),
);

function ScanStatus({onClose, failed}: Props & {failed?: boolean}) {
  return (
    <Dialog isOpen onOpenChange={open => !open && onClose()}>
      <DialogHeader title="Scan" onOpenChange={onClose} />
      {failed ? (
        <Text>Could not load the scanner. Check your connection and reload Castle.</Text>
      ) : (
        <Spinner label="Loading scanner…" />
      )}
    </Dialog>
  );
}

export function ScanButton({onOpen}: {onOpen: () => void}) {
  return (
    <Button
      label="Scan"
      icon={<Icon icon={ScanLine} size="sm" />}
      variant="ghost"
      size="sm"
      onClick={onOpen}
    />
  );
}

export function ScanDialog({onClose}: Props) {
  return (
    <Suspense fallback={<ScanStatus onClose={onClose} />}>
      <Scanner onClose={onClose} />
    </Suspense>
  );
}
