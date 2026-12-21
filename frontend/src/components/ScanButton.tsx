import {lazy, Suspense} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {ScanLine} from 'lucide-react';

const Scanner = lazy(() => import('../scan/Scanner'));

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

export function ScanDialog({onClose}: {onClose: () => void}) {
  return (
    <Suspense fallback={null}>
      <Scanner onClose={onClose} />
    </Suspense>
  );
}
