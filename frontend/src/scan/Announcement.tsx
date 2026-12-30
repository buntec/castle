import {useEffect, useState} from 'react';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {announceStatus} from './guidance';

// The only live region of a view. Hide the visible status next to it from
// screen readers. Pass an empty text to skip a step that needs no action.
export function Announcement({text, immediate}: {text: string; immediate: boolean}) {
  const [announcement, setAnnouncement] = useState('');
  useEffect(() => announceStatus(text, immediate, setAnnouncement), [text, immediate]);
  return (
    <VisuallyHidden as="section">
      <output aria-live="polite" aria-atomic="true">
        {announcement}
      </output>
    </VisuallyHidden>
  );
}
