import {useEffect, useState} from 'react';
import {VisuallyHidden} from '@astryxdesign/core/VisuallyHidden';
import {announceStatus} from './guidance';

// Keep this mounted while the text changes. Hide the visible copy from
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
