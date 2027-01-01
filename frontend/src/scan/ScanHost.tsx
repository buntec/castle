import {useEffect} from 'react';
import {usePairing} from './PairPhone';
import {Scanner} from './Scanner';

// Loaded with the first scan and mounted from then on, so that a paired phone
// stays when the scanner closes. Each scan mounts a new scanner.
export default function ScanHost({
  isOpen,
  onClose,
  onPaired,
}: {
  isOpen: boolean;
  onClose: () => void;
  onPaired: (paired: boolean) => void;
}) {
  const link = usePairing(isOpen);
  const {paired} = link;
  useEffect(() => {
    onPaired(paired);
    return () => onPaired(false);
  }, [paired, onPaired]);
  return isOpen && <Scanner link={link} onClose={onClose} />;
}
