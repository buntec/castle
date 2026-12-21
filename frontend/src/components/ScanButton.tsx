import {lazy, Suspense, useState} from 'react';
import {Button} from '@astryxdesign/core/Button';
import {Icon} from '@astryxdesign/core/Icon';
import {ScanLine} from 'lucide-react';

const Scanner = lazy(() => import('../scan/Scanner'));

export function ScanButton() {
  const [open, setOpen] = useState(false);
  return (
    <>
      <Button
        label="Scan"
        icon={<Icon icon={ScanLine} size="sm" />}
        variant="ghost"
        size="sm"
        onClick={() => setOpen(true)}
      />
      {open && (
        <Suspense fallback={null}>
          <Scanner onClose={() => setOpen(false)} />
        </Suspense>
      )}
    </>
  );
}
