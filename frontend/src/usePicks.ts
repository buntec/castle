import {useCallback, useEffect, useRef, useState} from 'react';

/**
 * Whether Shift was held for the latest click or key press. A checkbox's
 * change event does not say, so a range selection asks this instead.
 */
function useShiftHeld(): React.RefObject<boolean> {
  const held = useRef(false);
  useEffect(() => {
    const note = (e: PointerEvent | KeyboardEvent) => {
      held.current = e.shiftKey;
    };
    const release = () => {
      held.current = false;
    };
    const events = ['pointerdown', 'keydown', 'keyup'] as const;
    events.forEach(e => window.addEventListener(e, note, true));
    window.addEventListener('blur', release);
    return () => {
      events.forEach(e => window.removeEventListener(e, note, true));
      window.removeEventListener('blur', release);
    };
  }, []);
  return held;
}

type FileRef = {hash: string};

/** Only the clicked list can contribute a range (a map spot or a photo group). */
export function pickRange(
  picked: ReadonlySet<string>,
  list: FileRef[],
  anchor: string | null,
  hit: FileRef,
  isPicked: boolean,
) {
  const from = anchor == null ? -1 : list.findIndex(h => h.hash === anchor);
  const to = list.findIndex(h => h.hash === hit.hash);
  const range = from >= 0 && to >= 0
    ? list.slice(Math.min(from, to), Math.max(from, to) + 1)
    : [hit];
  const next = new Set(picked);
  for (const h of range) {
    if (isPicked) next.add(h.hash);
    else next.delete(h.hash);
  }
  return next;
}

export function usePicks<T extends FileRef>() {
  // Files picked for a change to many at once, and the last one picked or
  // unpicked, where a Shift-click range starts.
  const [picked, setPicked] = useState<ReadonlySet<string>>(() => new Set());
  const [anchor, setAnchor] = useState<string | null>(null);
  const isShiftHeld = useShiftHeld();
  const pickIn = useCallback(
    (list: T[]) => (hit: T, isPicked: boolean) => {
      const start = isShiftHeld.current ? anchor : null;
      setPicked(p => pickRange(p, list, start, hit, isPicked));
      setAnchor(hit.hash);
    },
    [anchor, isShiftHeld],
  );
  const clearPicked = useCallback(() => {
    setPicked(new Set());
    setAnchor(null);
  }, []);
  return {picked, setPicked, setAnchor, pickIn, clearPicked};
}
