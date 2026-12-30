import {useEffect, useRef, useState} from 'react';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {announceStatus, unsaid} from './guidance';

// Outcomes stay on screen long after they are news. Say each one once, as
// soon as the camera has settled, and say the text only on settling.
type Outcomes = {
  shown: string[];
  ready: string[]; // Those that may be said now.
  settled: boolean;
  said: Set<string>;
};
const none: Outcomes = {shown: [], ready: [], settled: false, said: new Set()};

// Keep this mounted while the text changes. Hide the visible copy from
// screen readers. Pass an empty text to skip a step that needs no action.
// A hint waits until it is stable and the rest has had time to be read.
export function Announcement({
  text,
  immediate,
  outcomes = none,
  hint,
}: {
  text: string;
  immediate: boolean;
  outcomes?: Outcomes;
  hint?: string;
}) {
  const [announcement, setAnnouncement] = useState('');
  const changed = useRef(0);
  const heard = useRef(false); // Something was said since the camera settled.
  const {shown, ready, settled, said} = outcomes;
  const [all, now] = [shown.join('\n'), ready.join('\n')];
  useEffect(() => {
    const fresh = unsaid(said, all.split('\n'), now.split('\n'));
    if (!settled) heard.current = false;
    if (heard.current && !fresh) return;
    changed.current = performance.now();
    return announceStatus(fresh || text, !!fresh || immediate, (text) => {
      heard.current = settled;
      setAnnouncement(text);
    });
  }, [text, immediate, settled, all, now, said]);
  useEffect(() => {
    if (!hint) return;
    const wait = Math.max(1000, changed.current + 3000 - performance.now());
    const timer = setTimeout(() => setAnnouncement(hint), wait);
    return () => clearTimeout(timer);
  }, [text, immediate, settled, now, hint]);
  return (
    <VisuallyHidden as="section">
      <output aria-live="polite" aria-atomic="true">
        {announcement}
      </output>
    </VisuallyHidden>
  );
}
