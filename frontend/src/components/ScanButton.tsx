import {lazy, Suspense, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Dialog, DialogHeader} from '@astryxdesign/core/Dialog';
import {Spinner} from '@astryxdesign/core/Spinner';
import {Text} from '@astryxdesign/core/Text';
import {Icon} from '@astryxdesign/core/Icon';
import {ScanLine, Smartphone} from 'lucide-react';

type Props = {onClose: () => void};
type DialogProps = Props & {isOpen: boolean; onPaired: (paired: boolean) => void};

// A tab left open across a server update can request an obsolete chunk.
// Keep that failure local to Scan and let the user finish other work.
const ScanHost = lazy(() =>
  import('../scan/ScanHost').catch(() => ({
    default: ({isOpen, onClose}: DialogProps) =>
      isOpen && <ScanStatus failed onClose={onClose} />,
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

export function ScanButton({onOpen, paired}: {onOpen: () => void; paired: boolean}) {
  return (
    <Button
      label={paired ? 'Scan, phone paired' : 'Scan'}
      tooltip={paired ? 'Phone paired' : undefined}
      endContent={paired ? <Icon icon={Smartphone} size="sm" color="accent" /> : undefined}
      icon={<Icon icon={ScanLine} size="sm" />}
      variant="ghost"
      size="sm"
      onClick={onOpen}>
      Scan
    </Button>
  );
}

// Loads the scanner when first opened, then keeps its paired phone.
export function ScanDialog(props: DialogProps) {
  const {isOpen, onClose} = props;
  const [loaded, setLoaded] = useState(isOpen);
  if (isOpen && !loaded) setLoaded(true);
  if (!loaded) return null;
  return (
    <Suspense fallback={isOpen && <ScanStatus onClose={onClose} />}>
      <ScanHost {...props} />
    </Suspense>
  );
}
