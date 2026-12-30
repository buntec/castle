import {useEffect, useRef, useState} from 'react';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {announceStatus} from './guidance';

// Keep this mounted while the text changes. Hide the visible copy from
// screen readers. Pass an empty text to skip a step that needs no action.
// A hint waits until it is stable and the text has had time to be read.
export function Announcement({
  text,
  immediate,
  hint,
}: {
  text: string;
  immediate: boolean;
  hint?: string;
}) {
  const [announcement, setAnnouncement] = useState('');
  const changed = useRef(0);
  useEffect(() => {
    changed.current = performance.now();
    return announceStatus(text, immediate, setAnnouncement);
  }, [text, immediate]);
  useEffect(() => {
    if (!hint) return;
    const wait = Math.max(1000, changed.current + 3000 - performance.now());
    const timer = setTimeout(() => setAnnouncement(hint), wait);
    return () => clearTimeout(timer);
  }, [text, immediate, hint]);
  return (
    <VisuallyHidden as="section">
      <output aria-live="polite" aria-atomic="true">
        {announcement}
      </output>
    </VisuallyHidden>
  );
}
